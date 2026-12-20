"""Scoped Codex read-only subagent discovery verification over disposable stdio App Server."""

MEMBERS = ['subagents.protocol.list']

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codex_fixture

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def ev_namespaced_call(call_id, namespace, name, arguments):
    if not isinstance(arguments, str):
        arguments = json.dumps(arguments)
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "function_call",
            "call_id": call_id,
            "namespace": namespace,
            "name": name,
            "arguments": arguments,
        },
    }


def tool_call_response(call_id, namespace, name, arguments, response_id):
    return [
        codex_fixture.ev_response_created(response_id),
        ev_namespaced_call(call_id, namespace, name, arguments),
        codex_fixture.ev_completed(response_id),
    ]


def parse_spawned_agent_id(raw_output):
    parsed = json.loads(raw_output)
    agent_id = parsed.get("agent_id")
    assert isinstance(agent_id, str) and len(agent_id) == 36, parsed
    return agent_id


def create_app_server_session(env, project, prompt_text):
    """Run one real persisted thread+turn using codex app-server against local fake Responses."""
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
            if not line:
                raise RuntimeError(f"EOF waiting for {method}")
            msg = json.loads(line)
            if msg.get("id") == req_id:
                if "error" in msg:
                    raise RuntimeError(f"{method} failed: {msg['error']}")
                return msg["result"]

    try:
        call(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-test", "title": "harnctl-test", "version": "0.1.0"},
                "capabilities": None,
            },
        )
        send({"method": "initialized"})
        started = call(
            "thread/start",
            {
                "cwd": str(project),
                "approvalPolicy": "never",
                "sandbox": "read-only",
                "ephemeral": False,
            },
        )
        thread_id = started["thread"]["id"]
        call(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": prompt_text}],
            },
        )
        while True:
            line = proc.stdout.readline()
            if not line:
                raise RuntimeError("EOF waiting for turn/completed")
            msg = json.loads(line)
            if (
                msg.get("method") == "turn/completed"
                and msg.get("params", {}).get("threadId") == thread_id
            ):
                break
        return thread_id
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


# Deterministic local responder that drives real Codex 0.179.0 multi_agent_v1 subagent spawning.
spawned = {}
spawned_lock = threading.Lock()
resp_seq = 0


def next_resp_id():
    global resp_seq
    with spawned_lock:
        resp_seq += 1
        return f"resp_sub_{resp_seq}"


def subagent_responder(captured):
    user_blob = "\n".join(captured.input_texts(role="user"))
    outputs = captured.function_call_outputs()
    rid = next_resp_id()

    if "ALPHA_PARENT_PROMPT" in user_blob:
        if "spawn_a1" not in outputs:
            return tool_call_response(
                "spawn_a1",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "ALPHA_CHILD_1_PROMPT", "agent_type": "worker"},
                rid,
            )
        if "spawn_a2" not in outputs:
            with spawned_lock:
                spawned["child_a1"] = parse_spawned_agent_id(outputs["spawn_a1"])
            return tool_call_response(
                "spawn_a2",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "ALPHA_CHILD_2_PROMPT", "agent_type": "explorer"},
                rid,
            )
        if "wait_a" not in outputs:
            c1 = parse_spawned_agent_id(outputs["spawn_a1"])
            c2 = parse_spawned_agent_id(outputs["spawn_a2"])
            with spawned_lock:
                spawned["child_a1"] = c1
                spawned["child_a2"] = c2
            return tool_call_response(
                "wait_a",
                "multi_agent_v1",
                "wait_agent",
                {"targets": [c1, c2], "timeout_ms": 15000},
                rid,
            )
        return codex_fixture.text_response("alpha-parent-done", response_id=rid, item_id=f"msg_{rid}")

    if "ALPHA_CHILD_1_PROMPT" in user_blob:
        if "spawn_grand_a1" not in outputs:
            return tool_call_response(
                "spawn_grand_a1",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "ALPHA_GRANDCHILD_PROMPT", "agent_type": "worker"},
                rid,
            )
        if "wait_grand_a1" not in outputs:
            g1 = parse_spawned_agent_id(outputs["spawn_grand_a1"])
            with spawned_lock:
                spawned["grandchild_a1"] = g1
            return tool_call_response(
                "wait_grand_a1",
                "multi_agent_v1",
                "wait_agent",
                {"targets": [g1], "timeout_ms": 15000},
                rid,
            )
        return codex_fixture.text_response("alpha-child-1-done", response_id=rid, item_id=f"msg_{rid}")

    if "ALPHA_CHILD_2_PROMPT" in user_blob:
        return codex_fixture.text_response("alpha-child-2-done", response_id=rid, item_id=f"msg_{rid}")

    if "ALPHA_GRANDCHILD_PROMPT" in user_blob:
        return codex_fixture.text_response("alpha-grandchild-done", response_id=rid, item_id=f"msg_{rid}")

    if "ALPHA_EMPTY_PARENT" in user_blob:
        return codex_fixture.text_response("alpha-empty-parent-done", response_id=rid, item_id=f"msg_{rid}")

    if "BETA_PARENT_PROMPT" in user_blob:
        if "spawn_b1" not in outputs:
            return tool_call_response(
                "spawn_b1",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "BETA_CHILD_1_PROMPT", "agent_type": "worker"},
                rid,
            )
        if "wait_b1" not in outputs:
            b1 = parse_spawned_agent_id(outputs["spawn_b1"])
            with spawned_lock:
                spawned["child_b1"] = b1
            return tool_call_response(
                "wait_b1",
                "multi_agent_v1",
                "wait_agent",
                {"targets": [b1], "timeout_ms": 15000},
                rid,
            )
        return codex_fixture.text_response("beta-parent-done", response_id=rid, item_id=f"msg_{rid}")

    if "BETA_CHILD_1_PROMPT" in user_blob:
        return codex_fixture.text_response("beta-child-1-done", response_id=rid, item_id=f"msg_{rid}")

    return codex_fixture.text_response("unexpected-fallback", response_id=rid, item_id=f"msg_{rid}")


# 1. Real Codex 0.179.0 subagent spawning + read-only discovery in an isolated fixture.
with codex_fixture.CodexFixture(
    responder=subagent_responder,
    extra_config="[agents]\nmax_depth = 2\nmax_threads = 6\n",
) as fixture:
    proj_a = fixture.root / "proj-a"
    proj_b = fixture.root / "proj-b"
    proj_a_link = fixture.root / "proj-a-link"
    regular_file = fixture.root / "not-a-dir.txt"
    for d in (proj_a, proj_b):
        d.mkdir()
    proj_a_link.symlink_to(proj_a)
    regular_file.write_text("file")

    parent_a1 = create_app_server_session(fixture.env, proj_a, "ALPHA_PARENT_PROMPT")
    parent_a2 = create_app_server_session(fixture.env, proj_a, "ALPHA_EMPTY_PARENT")
    parent_b1 = create_app_server_session(fixture.env, proj_b, "BETA_PARENT_PROMPT")

    assert not fixture.server.unexpected_requests, fixture.server.unexpected_requests
    child_a1 = spawned["child_a1"]
    child_a2 = spawned["child_a2"]
    grandchild_a1 = spawned["grandchild_a1"]
    child_b1 = spawned["child_b1"]

    trace_file = trace_arg if trace_arg is not None else fixture.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output and no trace on --help.
    help_res = run_cli(["codex", "--trace", "app-server", "subagents", "list", "--help"], env=fixture.env, cwd=proj_a)
    assert help_res.returncode == 0, help_res.stderr
    assert "--project <DIR>" in help_res.stdout
    assert "<PARENT_THREAD_ID>" in help_res.stdout
    assert "--descendants" in help_res.stdout
    assert "--source-kind <KIND>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities discovery advertises subagents.protocol.list accurately.
    caps = run_cli(["codex", "capabilities"], env=fixture.env, cwd=proj_a)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server subagents list"] == "subagents.protocol.list"
    entry = caps_res["reference"]["subagents.protocol.list"]
    assert entry["implemented"] is True
    assert entry["verified"] is True
    assert entry["available"] is True
    assert entry["requires_instance"] is False
    assert entry["interface"] == "App Server (stdio)"

    # Positive: direct children of parent_a1 in proj_a (intentionally different cwd=proj_b).
    direct_a1 = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert direct_a1.returncode == 0, direct_a1.stderr
    direct_json = json.loads(direct_a1.stdout)
    assert direct_json["meta"] == dict(
        harness="codex",
        capability="subagents.protocol.list",
        implementation="app-server",
        outcome="observed",
    )
    rows = direct_json["result"]["data"]
    assert {r["id"] for r in rows} == {child_a1, child_a2}, rows
    assert all(r["parentThreadId"] == parent_a1 for r in rows), rows
    assert all(r["cwd"] == str(proj_a) for r in rows), rows
    assert all(
        r["source"]["subAgent"]["thread_spawn"]["parent_thread_id"] == parent_a1 for r in rows
    ), rows
    assert {r["agentRole"] for r in rows} == {"worker", "explorer"}, rows

    # Positive: direct children of child_a1 -> [grandchild_a1].
    direct_c1 = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_a), child_a1],
        env=fixture.env,
        cwd=proj_a,
    )
    assert direct_c1.returncode == 0, direct_c1.stderr
    c1_rows = json.loads(direct_c1.stdout)["result"]["data"]
    assert [r["id"] for r in c1_rows] == [grandchild_a1], c1_rows
    assert c1_rows[0]["parentThreadId"] == child_a1

    # Positive: --descendants for parent_a1 returns full tree {child_a1, child_a2, grandchild_a1}.
    desc_a1 = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--descendants"],
        env=fixture.env,
        cwd=proj_b,
    )
    assert desc_a1.returncode == 0, desc_a1.stderr
    desc_rows = json.loads(desc_a1.stdout)["result"]["data"]
    parent_map = {r["id"]: r["parentThreadId"] for r in desc_rows}
    assert parent_map == {
        child_a1: parent_a1,
        child_a2: parent_a1,
        grandchild_a1: child_a1,
    }, parent_map

    # Positive: symlinked --project resolves to canonical proj_a.
    link_res = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_a_link), parent_a1],
        env=fixture.env,
        cwd=proj_b,
    )
    assert link_res.returncode == 0, link_res.stderr
    assert {r["id"] for r in json.loads(link_res.stdout)["result"]["data"]} == {child_a1, child_a2}

    # Positive: pagination with --limit 1 and --cursor.
    p1_res = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--limit",
            "1",
            "--sort-key",
            "created_at",
            "--sort-direction",
            "asc",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert p1_res.returncode == 0, p1_res.stderr
    p1 = json.loads(p1_res.stdout)["result"]
    assert len(p1["data"]) == 1 and p1["nextCursor"], p1
    p2_res = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--limit",
            "1",
            "--sort-key",
            "created_at",
            "--sort-direction",
            "asc",
            "--cursor",
            p1["nextCursor"],
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert p2_res.returncode == 0, p2_res.stderr
    p2 = json.loads(p2_res.stdout)["result"]
    assert len(p2["data"]) == 1
    assert {p1["data"][0]["id"], p2["data"][0]["id"]} == {child_a1, child_a2}

    # Positive: --descendants pagination (--limit 1 + --cursor) resolves omitted intermediate ancestors.
    desc_paged_ids = []
    desc_cursor = None
    for _ in range(4):
        cmd = [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--descendants",
            "--limit",
            "1",
            "--sort-key",
            "created_at",
            "--sort-direction",
            "asc",
        ]
        if desc_cursor is not None:
            cmd.extend(["--cursor", desc_cursor])
        res = run_cli(cmd, env=fixture.env, cwd=proj_b)
        assert res.returncode == 0, res.stderr
        page = json.loads(res.stdout)["result"]
        desc_paged_ids.extend(r["id"] for r in page["data"])
        desc_cursor = page["nextCursor"]
        if desc_cursor is None:
            break
    assert set(desc_paged_ids) == {child_a1, child_a2, grandchild_a1}, desc_paged_ids

    # Positive: filtered --descendants returning only grandchild resolves child -> parent via thread/read.
    desc_filtered = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--descendants",
            "--search",
            "ALPHA_GRANDCHILD_PROMPT",
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert desc_filtered.returncode == 0, desc_filtered.stderr
    assert [r["id"] for r in json.loads(desc_filtered.stdout)["result"]["data"]] == [grandchild_a1]

    # Negative: subdirectory of proj_a is not the exact project directory.
    proj_a_sub = proj_a / "nested"
    proj_a_sub.mkdir()
    sub_err = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_a_sub), parent_a1],
        env=fixture.env,
        cwd=proj_a_sub,
    )
    assert sub_err.returncode != 0 and not sub_err.stdout
    assert "parent thread does not belong to the requested project" in sub_err.stderr

    # Positive: --source-kind filtering.
    spawn_kind = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--source-kind",
            "subAgentThreadSpawn",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert spawn_kind.returncode == 0, spawn_kind.stderr
    assert {r["id"] for r in json.loads(spawn_kind.stdout)["result"]["data"]} == {child_a1, child_a2}

    review_kind = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--source-kind",
            "subAgentReview",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert review_kind.returncode == 0, review_kind.stderr
    assert json.loads(review_kind.stdout)["result"]["data"] == []

    # Positive: --search filters by subagent preview.
    searched = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            parent_a1,
            "--search",
            "ALPHA_CHILD_1_PROMPT",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert searched.returncode == 0, searched.stderr
    assert [r["id"] for r in json.loads(searched.stdout)["result"]["data"]] == [child_a1]

    # Positive: valid parent with no subagents returns empty list.
    empty_res = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_a), parent_a2],
        env=fixture.env,
        cwd=proj_a,
    )
    assert empty_res.returncode == 0, empty_res.stderr
    assert json.loads(empty_res.stdout)["result"]["data"] == []

    # Positive: proj_b parent sees only child_b1.
    proj_b_res = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_b), parent_b1],
        env=fixture.env,
        cwd=proj_a,
    )
    assert proj_b_res.returncode == 0, proj_b_res.stderr
    assert [r["id"] for r in json.loads(proj_b_res.stdout)["result"]["data"]] == [child_b1]

    # Negative: cross-project parent queries MUST fail without leaking the other project or children.
    for extra in ([], ["--descendants"]):
        cross = run_cli(
            ["codex", "app-server", "subagents", "list", "--project", str(proj_a), parent_b1, *extra],
            env=fixture.env,
            cwd=proj_a,
        )
        assert cross.returncode != 0 and not cross.stdout, (cross.returncode, cross.stdout, cross.stderr)
        assert "parent thread does not belong to the requested project" in cross.stderr, cross.stderr
        assert str(proj_b) not in cross.stderr
        assert child_b1 not in cross.stderr
        assert "BETA_" not in cross.stderr

    cross_rev = run_cli(
        ["codex", "app-server", "subagents", "list", "--project", str(proj_b), parent_a1],
        env=fixture.env,
        cwd=proj_b,
    )
    assert cross_rev.returncode != 0 and not cross_rev.stdout
    assert "parent thread does not belong to the requested project" in cross_rev.stderr

    # Negative: non-existent valid UUID parent fails cleanly.
    missing_res = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj_a),
            "019a0000-0000-7000-8000-000000000000",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout

    # Negative: invalid CLI inputs fail cleanly before RPC.
    for bad in (
        ["app-server", "subagents", "list"],
        ["app-server", "subagents", "list", parent_a1],
        ["app-server", "subagents", "list", "--project", str(proj_a)],
        ["app-server", "subagents", "list", "--project", str(fixture.root / "missing-dir"), parent_a1],
        ["app-server", "subagents", "list", "--project", str(regular_file), parent_a1],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1[:8]],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1.upper()],
        ["app-server", "subagents", "list", "--project", str(proj_a), "not-a-uuid"],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--limit", "0"],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--limit", "abc"],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--cursor", ""],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--search", "   "],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--source-kind", "cli"],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--sort-key", "invalid"],
        ["app-server", "subagents", "list", "--project", str(proj_a), parent_a1, "--sort-direction", "sideways"],
    ):
        res = run_cli(["codex", *bad], env=fixture.env, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

    # Confirm trace file contains observed receipt.
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert direct_json["meta"] in lines


# 2. Version gating with a controlled mock codex binary (0.178.0): must reject before spawning app-server.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    proj = work / "proj"
    proj.mkdir()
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
sys.exit(99)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(
        [
            "codex",
            "app-server",
            "subagents",
            "list",
            "--project",
            str(proj),
            "019a1234-5678-7abc-8def-0123456789ab",
        ],
        env=env,
        cwd=proj,
    )
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated subagents list must not spawn codex app-server"

print("Codex read-only subagent discovery, project isolation, parent-child linkage, and negative paths passed.")
