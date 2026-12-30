"""Read-only persisted rollout event recovery leaves sessions, project, and non-transient state untouched."""

MEMBERS = ["session.rollout.events"]

import json
from pathlib import Path
import subprocess
import sys

from verification.fixtures.codex.codex_fixture import CodexFixture, ev_completed, ev_response_created
from verification.fixtures.filesystem_fixture import snapshot

SQLITE_TRANSIENT_SUFFIXES = (".sqlite-shm", ".sqlite-wal")
SQLITE_DB_SUFFIXES = (".sqlite", ".sqlite-shm", ".sqlite-wal")

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]


def seed_v2_parent_and_child(env: dict, project: Path):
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

    def wait_turn(thread_id, turn_id):
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for turn/completed"
            msg = json.loads(line)
            if (
                msg.get("method") == "turn/completed"
                and msg.get("params", {}).get("threadId") == thread_id
                and msg.get("params", {}).get("turn", {}).get("id") == turn_id
            ):
                assert msg["params"]["turn"]["status"] == "completed", msg
                return

    try:
        call("initialize", {"clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"}, "capabilities": {"experimentalApi": True}})
        send({"method": "initialized"})
        parent = call("thread/start", {"cwd": str(project), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False})["thread"]["id"]
        turn = call("turn/start", {"threadId": parent, "input": [{"type": "text", "text": "CLEANUP_V2_PARENT"}]})["turn"]["id"]
        wait_turn(parent, turn)
        children = call("thread/list", {"cwd": str(project), "parentThreadId": parent})["data"]
        assert len(children) == 1, children
        child = children[0]["id"]
        # Direct thread/read establishes post-init SQLite baseline before harnctl reads.
        assert call("thread/read", {"threadId": child, "includeTurns": False})["thread"]["id"] == child
        return parent, child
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


def make_responder():
    seq = [0]

    def responder(captured):
        seq[0] += 1
        rid = f"resp_cln_{seq[0]}"
        user_texts = "\n".join(captured.input_texts(role="user"))
        outputs = captured.function_call_outputs()
        if "CLEANUP_V2_PARENT" in user_texts:
            if "sp" not in outputs:
                return [
                    ev_response_created(rid),
                    {
                        "type": "response.output_item.done",
                        "item": {
                            "type": "function_call",
                            "call_id": "sp",
                            "namespace": "collaboration",
                            "name": "spawn_agent",
                            "arguments": json.dumps({"task_name": "w_cln", "message": "CLEANUP_CHILD_TASK", "fork_turns": "none"}),
                        },
                    },
                    ev_completed(rid),
                ]
            if "wt" not in outputs:
                return [
                    ev_response_created(rid),
                    {
                        "type": "response.output_item.done",
                        "item": {
                            "type": "function_call",
                            "call_id": "wt",
                            "namespace": "collaboration",
                            "name": "wait_agent",
                            "arguments": json.dumps({"timeout_ms": 15000}),
                        },
                    },
                    ev_completed(rid),
                ]
            return [
                ev_response_created(rid),
                {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "id": f"m_{rid}", "content": [{"type": "output_text", "text": "PARENT_OK"}]}},
                ev_completed(rid),
            ]
        return [
            ev_response_created(rid),
            {"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "id": f"m_{rid}", "content": [{"type": "output_text", "text": "CHILD_OK"}]}},
            ev_completed(rid),
        ]

    return responder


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


with CodexFixture(responder=make_responder()) as fx:
    cfg = fx.codex_home / "config.toml"
    cfg.write_text(cfg.read_text(encoding="utf-8").replace("plugins = false\n", "plugins = false\nmulti_agent_v2 = true\n"), encoding="utf-8")

    proj_a = fx.project
    proj_b = fx.root / "proj-b"
    proj_b.mkdir()
    (proj_a / "keep.txt").write_text("untouched\n", encoding="utf-8")

    parent_id, child_id = seed_v2_parent_and_child(fx.env, proj_a)
    fx.server.clear_requests()

    before_paths = rel_paths(fx.root)
    before_non_transient = non_sqlite_transient(fx.root)
    before_sessions = snapshot(fx.codex_home / "sessions")

    root_res = run_cli(["rollout", "session", "events", "--project", str(proj_a), parent_id], env=fx.env, cwd=proj_b)
    assert root_res["meta"]["binding"] == "session.rollout.events"
    assert root_res["result"]["thread_id"] == parent_id

    child_res = run_cli(["rollout", "session", "events", "--project", str(proj_a), "--parent", parent_id, child_id], env=fx.env, cwd=proj_b)
    assert child_res["meta"]["binding"] == "session.rollout.events"
    assert child_res["result"]["thread_id"] == child_id

    # Repeat and failing invocations must remain deterministic and leave zero residue.
    assert run_cli(["rollout", "session", "events", "--project", str(proj_a), "--parent", parent_id, child_id], env=fx.env, cwd=proj_a)["result"] == child_res["result"]
    run_cli(["rollout", "session", "events", "--project", str(proj_b), child_id], env=fx.env, cwd=proj_a, fail=True)
    run_cli(["rollout", "session", "events", "--project", str(proj_a), "019d0000-0000-7000-8000-000000000099"], env=fx.env, cwd=proj_a, fail=True)

    assert not fx.server.requests and not fx.server.unexpected_requests
    assert rel_paths(fx.root) == before_paths
    assert snapshot(fx.codex_home / "sessions") == before_sessions
    assert non_sqlite_transient(fx.root) == before_non_transient
    assert list(fx.tmp.iterdir()) == []
