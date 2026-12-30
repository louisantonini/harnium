"""Read-only subagent protocol discovery leaves rollout and non-transient state untouched."""

MEMBERS = ["subagents.protocol.list"]

import json
from pathlib import Path
import subprocess
import sys
import threading

import verification.fixtures.codex.codex_fixture as codex_fixture

from verification.fixtures.filesystem_fixture import snapshot

SQLITE_TRANSIENT_SUFFIXES = (".sqlite-shm", ".sqlite-wal")
SQLITE_DB_SUFFIXES = (".sqlite", ".sqlite-shm", ".sqlite-wal")

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]

spawned = {}
lock = threading.Lock()
seq = 0


def next_rid():
    global seq
    with lock:
        seq += 1
        return f"resp_sub_{seq}"


def ev_namespaced_call(call_id, namespace, name, arguments):
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "function_call",
            "call_id": call_id,
            "namespace": namespace,
            "name": name,
            "arguments": json.dumps(arguments),
        },
    }


def tool_call_response(call_id, namespace, name, arguments, rid):
    return [
        codex_fixture.ev_response_created(rid),
        ev_namespaced_call(call_id, namespace, name, arguments),
        codex_fixture.ev_completed(rid),
    ]


def subagent_responder(captured):
    user_blob = "\n".join(captured.input_texts(role="user"))
    outputs = captured.function_call_outputs()
    rid = next_rid()
    if "PARENT_SUBAGENT_PROBE" in user_blob:
        if "spawn_1" not in outputs:
            return tool_call_response(
                "spawn_1",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "CHILD_SUBAGENT_PROBE", "agent_type": "worker"},
                rid,
            )
        if "wait_1" not in outputs:
            cid = json.loads(outputs["spawn_1"])["agent_id"]
            with lock:
                spawned["child"] = cid
            return tool_call_response(
                "wait_1",
                "multi_agent_v1",
                "wait_agent",
                {"targets": [cid], "timeout_ms": 15000},
                rid,
            )
        return codex_fixture.text_response("parent-done", response_id=rid, item_id=f"msg_{rid}")
    return codex_fixture.text_response("child-done", response_id=rid, item_id=f"msg_{rid}")


def seed_parent_session(env: dict, project: Path) -> str:
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    req_id = 0

    def send(obj):
        proc.stdin.write(json.dumps(obj) + "\n")
        proc.stdin.flush()

    def call(method, params=None):
        nonlocal req_id
        req_id += 1
        payload = {"id": req_id, "method": method}
        if params is not None:
            payload["params"] = params
        send(payload)
        while True:
            line = proc.stdout.readline()
            assert line, f"EOF waiting for {method}"
            msg = json.loads(line)
            if msg.get("id") == req_id:
                assert "result" in msg, msg
                return msg["result"]

    try:
        call("initialize", {"clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"}, "capabilities": None})
        send({"method": "initialized"})
        tid = call(
            "thread/start",
            {"cwd": str(project), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False},
        )["thread"]["id"]
        call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "PARENT_SUBAGENT_PROBE"}]})
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for turn/completed"
            msg = json.loads(line)
            if msg.get("method") == "turn/completed" and msg.get("params", {}).get("threadId") == tid:
                break
        return tid
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def run_cli(args: list[str], *, env: dict, cwd: Path, fail: bool = False):
    res = subprocess.run(
        [*cli, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    if fail:
        assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stdout, res.stderr)
        return None
    assert res.returncode == 0, (args, res.returncode, res.stderr)
    return json.loads(res.stdout)


def rel_paths(root: Path) -> set[Path]:
    return {
        p.relative_to(root)
        for p in root.rglob("*")
        if not p.name.endswith(SQLITE_TRANSIENT_SUFFIXES)
    }


def non_sqlite_transient(root: Path) -> dict:
    dir_mtime_ok = {Path("tmp"), Path("codex"), Path("codex/tmp"), Path("codex/tmp/arg0-macos")}
    return {
        p: (e[0], e[1], None, e[3]) if p in dir_mtime_ok else e
        for p, e in snapshot(root).items()
        if not str(p).endswith(SQLITE_DB_SUFFIXES)
    }


with codex_fixture.CodexFixture(
    responder=subagent_responder,
    extra_config="[agents]\nmax_depth = 2\nmax_threads = 4\n",
) as fx:
    (fx.project / "keep.txt").write_text("untouched\n", encoding="utf-8")
    parent_tid = seed_parent_session(fx.env, fx.project)
    child_tid = spawned["child"]
    fx.server.clear_requests()

    before_paths = rel_paths(fx.root)
    before_non_transient = non_sqlite_transient(fx.root)
    before_sessions = snapshot(fx.codex_home / "sessions")

    res1 = run_cli(
        ["app-server", "subagents", "list", "--project", str(fx.project), parent_tid],
        env=fx.env,
        cwd=fx.project,
    )
    assert res1["meta"]["binding"] == "subagents.protocol.list"
    rows = res1["result"]["data"]
    assert [r["id"] for r in rows] == [child_tid], rows
    assert rows[0]["parentThreadId"] == parent_tid

    # Repeat, failure probe, and repeat after failure.
    res2 = run_cli(
        ["app-server", "subagents", "list", "--project", str(fx.project), parent_tid],
        env=fx.env,
        cwd=fx.project,
    )
    assert res2["result"] == res1["result"]

    run_cli(
        ["app-server", "subagents", "list", "--project", str(fx.root / "missing-proj"), parent_tid],
        env=fx.env,
        cwd=fx.project,
        fail=True,
    )

    res3 = run_cli(
        ["app-server", "subagents", "list", "--project", str(fx.project), parent_tid],
        env=fx.env,
        cwd=fx.project,
    )
    assert res3["result"] == res1["result"]

    assert not fx.server.requests and not fx.server.unexpected_requests
    assert rel_paths(fx.root) == before_paths
    assert snapshot(fx.codex_home / "sessions") == before_sessions
    assert non_sqlite_transient(fx.root) == before_non_transient
    assert list(fx.tmp.iterdir()) == []
