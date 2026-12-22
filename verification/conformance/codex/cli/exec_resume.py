"""Continue a native exec thread by explicit UUID after its original writer exits."""
MEMBERS = ["exec.control.resume"]

import json
from pathlib import Path
import sys
from verification.fixtures.codex.codex_fixture import CodexFixture

cli = [Path(sys.argv[1]).resolve(), "codex", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with CodexFixture() as fx:
    first = fx.exec("independent-seed", ephemeral=False, json_output=True)
    assert first.returncode == 0, first.stderr
    tid, = [e["thread_id"] for e in map(json.loads, first.stdout.splitlines()) if e["type"] == "thread.started"]
    args = [*cli, "cli", "exec", "--strict-config", "--skip-git-repo-check", "--sandbox", "read-only", "--resume", tid]
    fx.server.clear_requests()
    fx.server.queue_text("resumed-response")
    turn = fx.run_cmd([*args, "--", "-resume-probe"])
    assert turn.returncode == 0, turn.stderr
    body = json.loads(turn.stdout)["result"]
    assert body["thread_id"] == tid and body["text"] == "resumed-response"
    inputs = fx.server.requests[-1].input_texts(role="user")
    assert any("independent-seed" in text for text in inputs)
    assert any("-resume-probe" in text for text in inputs)
    assert not fx.server.unexpected_requests

    # An unknown UUID must never silently start a fresh turn.
    fx.server.clear_requests()
    missing = [*args[:-1], "00000000-0000-4000-8000-000000000001", "--", "never submit"]
    rejected = fx.run_cmd(missing)
    assert rejected.returncode != 0 and not fx.server.requests


def spawn_child_session(model_v2: bool, parent_prompt: str, child_prompt: str):
    """Create a persisted parent + child session in an isolated fixture and return (fx, parent_id, child_id)."""
    import subprocess
    import threading
    from verification.fixtures.codex.codex_fixture import ev_completed, ev_response_created, text_response

    seq = [0]
    lock = threading.Lock()
    spawned = {}

    def next_rid():
        with lock:
            seq[0] += 1
            return f"resp_exec_sub_{seq[0]}"

    def responder(captured):
        user_blob = "\n".join(captured.input_texts(role="user"))
        body_str = json.dumps(captured.body or {})
        outputs = captured.function_call_outputs()
        rid = next_rid()
        if parent_prompt in user_blob:
            if "c_spawn" not in outputs:
                ns = "collaboration" if model_v2 else "multi_agent_v1"
                call_args = (
                    {"task_name": "worker_exec", "message": child_prompt, "fork_turns": "none"}
                    if model_v2
                    else {"message": child_prompt, "agent_type": "worker"}
                )
                return [
                    ev_response_created(rid),
                    {
                        "type": "response.output_item.done",
                        "item": {
                            "type": "function_call",
                            "call_id": "c_spawn",
                            "namespace": ns,
                            "name": "spawn_agent",
                            "arguments": json.dumps(call_args),
                        },
                    },
                    ev_completed(rid),
                ]
            if not model_v2:
                cid = json.loads(outputs["c_spawn"])["agent_id"]
                with lock:
                    spawned["child"] = cid
                if "c_wait" not in outputs:
                    return [
                        ev_response_created(rid),
                        {
                            "type": "response.output_item.done",
                            "item": {
                                "type": "function_call",
                                "call_id": "c_wait",
                                "namespace": "multi_agent_v1",
                                "name": "wait_agent",
                                "arguments": json.dumps({"targets": [cid], "timeout_ms": 15000}),
                            },
                        },
                        ev_completed(rid),
                    ]
            return text_response("parent-done", response_id=rid, item_id=f"msg_{rid}")
        if "v1-child-resume-probe" in body_str:
            return text_response("resumed-child-reply", response_id=rid, item_id=f"msg_{rid}")
        if child_prompt in body_str and parent_prompt not in body_str:
            return text_response(f"child-seed-ok-{child_prompt}", response_id=rid, item_id=f"msg_{rid}")
        return text_response("resumed-child-reply", response_id=rid, item_id=f"msg_{rid}")

    fx = CodexFixture(responder=responder)
    fx.start()
    try:
        if model_v2:
            cfg = fx.codex_home / "config.toml"
            cfg.write_text(
                cfg.read_text().replace("plugins = false\n", "plugins = false\nmulti_agent_v2 = true\n"),
                encoding="utf-8",
            )
        proc = subprocess.Popen(
            ["codex", "app-server", "--listen", "stdio://"],
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        req_id = 0

        def call(method, params=None):
            nonlocal req_id
            req_id += 1
            proc.stdin.write(json.dumps({"id": req_id, "method": method, **({"params": params} if params is not None else {})}) + "\n")
            proc.stdin.flush()
            while True:
                msg = json.loads(proc.stdout.readline())
                if msg.get("id") == req_id:
                    assert "result" in msg, msg
                    return msg["result"]

        try:
            call("initialize", {"clientInfo": {"name": "harnctl-test", "version": "0.1.0"}, "capabilities": {"experimentalApi": True}})
            proc.stdin.write(json.dumps({"method": "initialized"}) + "\n")
            proc.stdin.flush()
            pid = call("thread/start", {"cwd": str(fx.project), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False})["thread"]["id"]
            call("turn/start", {"threadId": pid, "input": [{"type": "text", "text": parent_prompt}]})
            while True:
                msg = json.loads(proc.stdout.readline())
                if msg.get("method") == "turn/completed" and msg.get("params", {}).get("threadId") == pid:
                    break
            if model_v2:
                import time
                deadline = time.monotonic() + 10.0
                while time.monotonic() < deadline:
                    rows = call("thread/list", {"cwd": str(fx.project), "parentThreadId": pid, "sourceKinds": ["subAgentThreadSpawn"]})["data"]
                    if rows:
                        cid = rows[0]["id"]
                        ch = call("thread/read", {"threadId": cid, "includeTurns": False})["thread"]
                        if ch["status"]["type"] == "idle":
                            spawned["child"] = cid
                            break
                    time.sleep(0.05)
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass
            proc.wait(timeout=10)
        return fx, pid, spawned["child"]
    except Exception:
        fx.close()
        raise


# Multi-agent V1 child supports independent cold CLI resume.
fx_v1, _, v1_child = spawn_child_session(False, "EXEC_V1_PARENT", "EXEC_V1_CHILD")
try:
    fx_v1.server.clear_requests()
    v1_res = fx_v1.run_cmd([*cli, "cli", "exec", "--strict-config", "--skip-git-repo-check", "--sandbox", "read-only", "--resume", v1_child, "--", "v1-child-resume-probe"])
    assert v1_res.returncode == 0, v1_res.stderr
    v1_body = json.loads(v1_res.stdout)["result"]
    assert v1_body["thread_id"] == v1_child and v1_body["text"] == "resumed-child-reply"
    v1_blob = json.dumps(fx_v1.server.requests[-1].body["input"])
    assert "EXEC_V1_CHILD" in v1_blob and "v1-child-resume-probe" in v1_blob
finally:
    fx_v1.close()

# Multi-agent V2 cold child rejects independent CLI resume until parent is resumed.
fx_v2, _, v2_child = spawn_child_session(True, "EXEC_V2_PARENT", "EXEC_V2_CHILD")
try:
    fx_v2.server.clear_requests()
    v2_res = fx_v2.run_cmd([*cli, "cli", "exec", "--strict-config", "--skip-git-repo-check", "--sandbox", "read-only", "--resume", v2_child, "--", "v2-child-resume-rejected"])
    assert v2_res.returncode != 0
    v2_doc = json.loads(v2_res.stdout)
    assert v2_doc["result"]["status"] == "failed", v2_doc
    assert v2_doc["result"]["exit_code"] != 0, v2_doc
    assert "resume the parent first" in v2_doc["result"]["error"]["message"], v2_doc
    assert "resume the parent first" in v2_res.stderr, v2_res.stderr
    assert not fx_v2.server.requests
finally:
    fx_v2.close()
