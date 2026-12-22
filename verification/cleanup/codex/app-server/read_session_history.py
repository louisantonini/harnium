"""Read-only persisted session, turn, and item reads leave rollout and non-transient state untouched."""

MEMBERS = [
    "session.thread.list",
    "session.thread.read",
    "session.thread.turns.list",
    "session.thread.items.list",
    "session.thread.items.read",
]

import json
from pathlib import Path
import subprocess
import sys

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.filesystem_fixture import snapshot

SQLITE_TRANSIENT_SUFFIXES = (".sqlite-shm", ".sqlite-wal")
SQLITE_DB_SUFFIXES = (".sqlite", ".sqlite-shm", ".sqlite-wal")

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]


def create_multi_turn_session(env: dict, project: Path, prompts: list[str]):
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

    def wait_turn_completed():
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for turn/completed"
            msg = json.loads(line)
            if msg.get("method") == "turn/completed":
                assert msg["params"]["turn"]["status"] == "completed", msg
                return msg["params"]["turn"]["id"]

    try:
        call("initialize", {"clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"}, "capabilities": None})
        send({"method": "initialized"})
        started = call(
            "thread/start",
            {"cwd": str(project), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": False},
        )
        tid = started["thread"]["id"]
        turn_ids = []
        for text in prompts:
            call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": text}]})
            turn_ids.append(wait_turn_completed())
        return tid, turn_ids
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


def direct_thread_read(env: dict, project: Path, tid: str):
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
    try:
        proc.stdin.write(
            json.dumps(
                {"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"}, "capabilities": None}}
            )
            + "\n"
        )
        proc.stdin.flush()
        while json.loads(proc.stdout.readline()).get("id") != 1:
            pass
        proc.stdin.write(json.dumps({"method": "initialized"}) + "\n")
        proc.stdin.write(json.dumps({"id": 2, "method": "thread/read", "params": {"threadId": tid, "includeTurns": True}}) + "\n")
        proc.stdin.flush()
        while True:
            msg = json.loads(proc.stdout.readline())
            if msg.get("id") == 2:
                assert "result" in msg, msg
                return msg["result"]
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=10)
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


with CodexFixture() as fx:
    proj_a = fx.project
    proj_b = fx.root / "proj-b"
    proj_b.mkdir()
    (proj_a / "keep.txt").write_text("alpha\n", encoding="utf-8")
    (proj_b / "keep.txt").write_text("beta\n", encoding="utf-8")

    fx.server.queue_text("alpha-turn-1")
    fx.server.queue_text("alpha-turn-2")
    tid_a, (turn_a1, turn_a2) = create_multi_turn_session(fx.env, proj_a, ["alpha prompt 1", "alpha prompt 2"])

    fx.server.queue_text("beta-turn-1")
    tid_b, _ = create_multi_turn_session(fx.env, proj_b, ["beta prompt 1"])
    fx.server.clear_requests()

    # Matched direct read establishes post-init baseline before harnctl reads.
    direct_res = direct_thread_read(fx.env, proj_a, tid_a)
    assert direct_res["thread"]["id"] == tid_a
    assert len(direct_res["thread"]["turns"]) == 2

    before_paths = rel_paths(fx.root)
    before_non_transient = non_sqlite_transient(fx.root)
    before_sessions = snapshot(fx.codex_home / "sessions")

    listed = run_cli(["app-server", "session", "list", "--project", str(proj_a)], env=fx.env, cwd=proj_b)
    assert listed["meta"]["binding"] == "session.thread.list"
    assert {r["id"] for r in listed["result"]["data"]} == {tid_a}

    read_res = run_cli(
        ["app-server", "session", "read", "--project", str(proj_a), tid_a, "--include-turns"],
        env=fx.env,
        cwd=proj_b,
    )
    assert read_res["meta"]["binding"] == "session.thread.read"
    assert read_res["result"]["thread"]["id"] == tid_a
    assert [t["id"] for t in read_res["result"]["thread"]["turns"]] == [turn_a1, turn_a2]

    turns_res = run_cli(["app-server", "session", "turns", "--project", str(proj_a), tid_a], env=fx.env, cwd=proj_b)
    assert turns_res["meta"]["binding"] == "session.thread.turns.list"
    assert {t["id"] for t in turns_res["result"]["data"]} == {turn_a1, turn_a2}

    items_res = run_cli(
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--turn", turn_a1],
        env=fx.env,
        cwd=proj_b,
    )
    assert items_res["meta"]["binding"] == "session.thread.items.list"
    assert len(items_res["result"]["data"]) >= 2
    first_item_id = items_res["result"]["data"][0]["item"]["id"]

    item_read_res = run_cli(
        [
            "app-server",
            "session",
            "items",
            "read",
            "--project",
            str(proj_a),
            tid_a,
            "--turn",
            turn_a1,
            "--item",
            first_item_id,
            "--experimental",
        ],
        env=fx.env,
        cwd=proj_b,
    )
    assert item_read_res["meta"]["binding"] == "session.thread.items.read"
    assert item_read_res["result"]["data"][0]["item"]["id"] == first_item_id

    # Repeat and failing invocations must leave zero residue.
    assert run_cli(["app-server", "session", "list", "--project", str(proj_a)], env=fx.env, cwd=proj_a)["result"] == listed["result"]
    run_cli(
        ["app-server", "session", "read", "--project", str(proj_a), "01950000-0000-7000-8000-000000000099"],
        env=fx.env,
        cwd=proj_a,
        fail=True,
    )
    run_cli(
        ["app-server", "session", "turns", "--project", str(fx.root / "missing-proj"), tid_a],
        env=fx.env,
        cwd=proj_a,
        fail=True,
    )
    assert run_cli(["app-server", "session", "turns", "--project", str(proj_a), tid_a], env=fx.env, cwd=proj_b)["result"] == turns_res["result"]

    assert not fx.server.requests and not fx.server.unexpected_requests
    assert rel_paths(fx.root) == before_paths
    assert snapshot(fx.codex_home / "sessions") == before_sessions
    assert non_sqlite_transient(fx.root) == before_non_transient
    assert list(fx.tmp.iterdir()) == []
