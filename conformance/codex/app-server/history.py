"""Scoped Codex paged turn and item snapshot recovery verification over disposable stdio App Server."""

MEMBERS = ['session.thread.items.list', 'session.thread.items.read', 'session.thread.turns.list']

import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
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


def create_multi_turn_session(env, project, prompts):
    """Create one real persisted thread with multiple turns via codex app-server against local mock."""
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

    def wait_turn_completed():
        while True:
            line = proc.stdout.readline()
            if not line:
                raise RuntimeError("EOF waiting for turn/completed")
            msg = json.loads(line)
            if msg.get("method") == "turn/completed":
                return msg["params"]["turn"]["id"]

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
        turn_ids = []
        for prompt_text in prompts:
            call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": prompt_text}],
                },
            )
            turn_ids.append(wait_turn_completed())
        return thread_id, turn_ids
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def call_app_server_raw(env, project, calls, *, experimental=True):
    """Execute raw JSON-RPC requests against disposable stdio codex app-server and return full frames."""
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

    def raw_call(method, params=None):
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
                return msg

    try:
        caps = {"experimentalApi": True} if experimental else None
        init = raw_call(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-test", "title": "harnctl-test", "version": "0.1.0"},
                "capabilities": caps,
            },
        )
        assert "result" in init, init
        send({"method": "initialized"})
        return [raw_call(method, params) for method, params in calls]
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


# Real Codex paged turn/item snapshot recovery in an isolated fixture.
with codex_fixture.CodexFixture() as fixture:
    proj_a = fixture.root / "proj-a"
    proj_b = fixture.root / "proj-b"
    proj_a_link = fixture.root / "proj-a-link"
    regular_file = fixture.root / "not-a-dir.txt"
    for d in (proj_a, proj_b):
        d.mkdir()
    proj_a_link.symlink_to(proj_a)
    regular_file.write_text("file")

    # Queue deterministic local fake Responses replies (no external traffic).
    fixture.server.queue_text("alpha-reply-turn-1")
    fixture.server.queue_text("alpha-reply-turn-2")
    tid_a, [turn_a1, turn_a2] = create_multi_turn_session(
        fixture.env,
        proj_a,
        ["alpha prompt one", "alpha prompt two"],
    )

    fixture.server.queue_text("beta-secret-reply")
    tid_b, [turn_b1] = create_multi_turn_session(
        fixture.env,
        proj_b,
        ["beta secret prompt"],
    )

    assert not fixture.server.unexpected_requests, fixture.server.unexpected_requests

    trace_file = trace_arg if trace_arg is not None else fixture.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output for all three history commands emits no trace.
    for cmd_path, expected_flags in (
        (["app-server", "session", "turns"], ("--project <DIR>", "<THREAD_ID>", "--limit <COUNT>", "--cursor <CURSOR>", "--items-view <VIEW>", "--experimental")),
        (["app-server", "session", "items"], ("--project <DIR>", "<THREAD_ID>", "--turn <TURN_ID>", "--anchor-item <ITEM_ID>", "--experimental")),
        (["app-server", "session", "items", "read"], ("--project <DIR>", "<THREAD_ID>", "--turn <TURN_ID>", "--item <ITEM_ID>", "--experimental")),
    ):
        res = run_cli(["codex", "--trace", *cmd_path, "--help"], env=fixture.env, cwd=proj_a)
        assert res.returncode == 0, (cmd_path, res.stderr)
        assert not res.stderr, (cmd_path, res.stderr)
        for token in expected_flags:
            assert token in res.stdout, (cmd_path, token, res.stdout)

    # Capabilities discovery advertises all three operations accurately.
    caps = run_cli(["codex", "bindings"], env=fixture.env, cwd=proj_a)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server session turns"] == "session.thread.turns.list"
    assert caps_res["commands"]["app-server session items"] == "session.thread.items.list"
    assert caps_res["commands"]["app-server session items read"] == "session.thread.items.read"
    for op_name in (
        "session.thread.turns.list",
        "session.thread.items.list",
        "session.thread.items.read",
    ):
        entry = caps_res["interfaces"]["app-server"][op_name]
        assert entry["implemented"] is True, op_name
        assert entry["available"] is True, op_name
        assert entry["requires_instance"] is False, op_name
        assert entry["implementation"]["mechanism"] == "stdio", op_name

    # Positive: paged turns recovery (default desc, limit 1 -> page 1 then cursor -> page 2).
    turns_p1 = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "app-server",
            "session",
            "turns",
            "--project",
            str(proj_a),
            tid_a,
            "--limit",
            "1",
        ],
        env=fixture.env,
        cwd=proj_b,  # intentionally different cwd from --project
    )
    assert turns_p1.returncode == 0, turns_p1.stderr
    turns_p1_json = json.loads(turns_p1.stdout)
    assert turns_p1_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="session.thread.turns.list",
        implementation="app-server",
        outcome="observed",
    )
    tp1 = turns_p1_json["result"]
    assert tp1["recovery"] == dict(
        kind="snapshot",
        event_replay=False,
        experimental_api=False,
        history_mode="paginated",
    ), tp1["recovery"]
    assert tp1["thread_id"] == tid_a
    assert tp1["project"] == str(proj_a)
    assert len(tp1["data"]) == 1
    assert tp1["data"][0]["id"] == turn_a2
    assert tp1["next_cursor"], tp1
    assert tp1["backwards_cursor"], tp1

    turns_p2 = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "turns",
            "--project",
            str(proj_a_link),  # symlinked project resolves to canonical proj_a
            tid_a,
            "--limit",
            "1",
            "--cursor",
            tp1["next_cursor"],
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert turns_p2.returncode == 0, turns_p2.stderr
    tp2 = json.loads(turns_p2.stdout)["result"]
    assert len(tp2["data"]) == 1
    assert tp2["data"][0]["id"] == turn_a1
    assert tp2["next_cursor"] is None

    # Positive: ascending turns with --items-view notLoaded and experimental opt-in.
    turns_asc = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "turns",
            "--project",
            str(proj_a),
            tid_a,
            "--sort-direction",
            "asc",
            "--items-view",
            "notLoaded",
            "--experimental",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert turns_asc.returncode == 0, turns_asc.stderr
    tasc = json.loads(turns_asc.stdout)["result"]
    assert tasc["recovery"]["kind"] == "snapshot"
    assert tasc["recovery"]["event_replay"] is False
    assert tasc["recovery"]["experimental_api"] is True
    assert [t["id"] for t in tasc["data"]] == [turn_a1, turn_a2]
    assert all(t["items"] == [] and t["itemsView"] == "notLoaded" for t in tasc["data"])

    # Positive: paged items recovery across whole thread with --limit 2 and --cursor.
    items_p1 = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "app-server",
            "session",
            "items",
            "--project",
            str(proj_a),
            tid_a,
            "--limit",
            "2",
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert items_p1.returncode == 0, items_p1.stderr
    items_p1_json = json.loads(items_p1.stdout)
    assert items_p1_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="session.thread.items.list",
        implementation="app-server",
        outcome="observed",
    )
    ip1 = items_p1_json["result"]
    assert ip1["recovery"] == dict(
        kind="snapshot",
        event_replay=False,
        experimental_api=False,
        history_mode="paginated",
    ), ip1["recovery"]
    assert ip1["turn_id"] is None
    assert len(ip1["data"]) == 2
    assert ip1["next_cursor"], ip1

    items_p2 = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "items",
            "--project",
            str(proj_a),
            tid_a,
            "--limit",
            "2",
            "--cursor",
            ip1["next_cursor"],
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert items_p2.returncode == 0, items_p2.stderr
    ip2 = json.loads(items_p2.stdout)["result"]
    assert len(ip2["data"]) >= 2
    all_items = ip1["data"] + ip2["data"]
    all_blob = json.dumps(all_items)
    assert "alpha prompt one" in all_blob and "alpha-reply-turn-1" in all_blob
    assert "alpha prompt two" in all_blob and "alpha-reply-turn-2" in all_blob

    # Positive: single-turn items list + exclusive --anchor-item pagination.
    t1_items_res = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "items",
            "--project",
            str(proj_a),
            tid_a,
            "--turn",
            turn_a1,
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert t1_items_res.returncode == 0, t1_items_res.stderr
    t1_items = json.loads(t1_items_res.stdout)["result"]
    assert t1_items["turn_id"] == turn_a1
    assert len(t1_items["data"]) >= 2
    assert all(entry["turnId"] == turn_a1 for entry in t1_items["data"])
    first_item_id = t1_items["data"][0]["item"]["id"]
    second_item_id = t1_items["data"][1]["item"]["id"]

    anchored = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "items",
            "--project",
            str(proj_a),
            tid_a,
            "--turn",
            turn_a1,
            "--anchor-item",
            first_item_id,
            "--sort-direction",
            "asc",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert anchored.returncode == 0, anchored.stderr
    anchored_ids = [e["item"]["id"] for e in json.loads(anchored.stdout)["result"]["data"]]
    assert first_item_id not in anchored_ids
    assert second_item_id in anchored_ids

    # Positive: experimental --defer-images and --defer-command-output on session items.
    exp_items = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "items",
            "--project",
            str(proj_a),
            tid_a,
            "--turn",
            turn_a1,
            "--defer-images",
            "--defer-command-output",
            "--experimental",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert exp_items.returncode == 0, exp_items.stderr
    assert json.loads(exp_items.stdout)["result"]["recovery"]["experimental_api"] is True

    # Positive: experimental session items read by exact item IDs.
    read_res = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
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
            "--item",
            second_item_id,
            "--experimental",
        ],
        env=fixture.env,
        cwd=proj_b,
    )
    assert read_res.returncode == 0, read_res.stderr
    read_json = json.loads(read_res.stdout)
    assert read_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="session.thread.items.read",
        implementation="app-server",
        outcome="observed",
    )
    rr = read_json["result"]
    assert rr["recovery"] == dict(
        kind="snapshot",
        event_replay=False,
        experimental_api=True,
        history_mode="paginated",
    ), rr["recovery"]
    assert rr["thread_id"] == tid_a
    assert rr["project"] == str(proj_a)
    assert rr["turn_id"] == turn_a1
    assert [e["item"]["id"] for e in rr["data"]] == [first_item_id, second_item_id]

    # Negative: cross-project recovery MUST fail without leaking target project path or content.
    for cross_cmd in (
        ["app-server", "session", "turns", "--project", str(proj_a), tid_b],
        ["app-server", "session", "items", "--project", str(proj_a), tid_b],
        [
            "app-server","session",
            "items",
            "read",
            "--project",
            str(proj_a),
            tid_b,
            "--turn",
            turn_b1,
            "--item",
            first_item_id,
            "--experimental",
        ],
    ):
        cross = run_cli(["codex", *cross_cmd], env=fixture.env, cwd=proj_a)
        assert cross.returncode != 0 and not cross.stdout, (cross_cmd, cross.stdout, cross.stderr)
        assert "does not belong to the requested project" in cross.stderr, cross.stderr
        assert str(proj_b) not in cross.stderr
        assert "beta secret" not in cross.stderr
        assert "beta-secret-reply" not in cross.stderr

    # Negative: experimental gating, scope, and pagination validation.
    missing_tid = "019a0000-0000-7000-8000-000000000000"
    for bad in (
        # Experimental gating
        ["app-server", "session", "turns", "--project", str(proj_a), tid_a, "--defer-images"],
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--defer-images"],
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--turn", turn_a1, "--defer-command-output"],
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--turn", turn_a1, "--defer-mcp-output"],
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--defer-command-output", "--experimental"],
        ["app-server", "session", "items", "read", "--project", str(proj_a), tid_a, "--turn", turn_a1, "--item", first_item_id],
        # Anchor / cursor constraints
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--anchor-item", first_item_id],
        ["app-server", "session", "items", "--project", str(proj_a), tid_a, "--turn", turn_a1, "--cursor", "c1", "--anchor-item", first_item_id],
        # Invalid scope & pagination inputs
        ["app-server", "session", "turns", "--project", str(proj_a), tid_a[:8]],
        ["app-server", "session", "turns", "--project", str(proj_a), tid_a.upper()],
        ["app-server", "session", "turns", "--project", str(fixture.root / "missing-dir"), tid_a],
        ["app-server", "session", "turns", "--project", str(regular_file), tid_a],
        ["app-server", "session", "turns", "--project", str(proj_a), tid_a, "--limit", "0"],
        ["app-server", "session", "turns", "--project", str(proj_a), tid_a, "--cursor", ""],
        ["app-server", "session", "turns", "--project", str(proj_a), missing_tid],
        ["app-server", "session", "items", "--project", str(proj_a), missing_tid],
    ):
        res = run_cli(["codex", *bad], env=fixture.env, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

    # Positive: turns.list default/summary omits intermediate tool items while --items-view full recovers all ThreadItems.
    fixture.server.queue_response([
        codex_fixture.ev_response_created("resp_tool_1"),
        codex_fixture.ev_function_call("call_tool_1", "exec_command", {"cmd": "echo history-probe"}),
        codex_fixture.ev_completed("resp_tool_1"),
    ])
    fixture.server.queue_text("tool-turn-reply")
    tid_tool, [turn_tool] = create_multi_turn_session(
        fixture.env,
        proj_a,
        ["run echo command"],
    )
    assert not fixture.server.unexpected_requests, fixture.server.unexpected_requests

    native_default_res, native_summary_res, native_full_res = call_app_server_raw(
        fixture.env,
        proj_a,
        [
            ("thread/turns/list", {"threadId": tid_tool}),
            ("thread/turns/list", {"threadId": tid_tool, "itemsView": "summary"}),
            ("thread/turns/list", {"threadId": tid_tool, "itemsView": "full"}),
        ],
        experimental=False,
    )
    native_default = native_default_res["result"]["data"]
    native_summary = native_summary_res["result"]["data"]
    native_full = native_full_res["result"]["data"]
    assert native_default == native_summary
    assert len(native_default) == 1 and native_default[0]["itemsView"] == "summary"
    assert [i["type"] for i in native_default[0]["items"]] == ["userMessage", "agentMessage"], native_default
    assert len(native_full) == 1 and native_full[0]["itemsView"] == "full"
    assert [i["type"] for i in native_full[0]["items"]] == [
        "userMessage",
        "commandExecution",
        "agentMessage",
    ], native_full

    cli_turns_default = run_cli(
        ["codex", "app-server", "session", "turns", "--project", str(proj_a), tid_tool],
        env=fixture.env,
        cwd=proj_a,
    )
    cli_turns_summary = run_cli(
        ["codex", "app-server", "session", "turns", "--project", str(proj_a), tid_tool, "--items-view", "summary"],
        env=fixture.env,
        cwd=proj_a,
    )
    cli_turns_full = run_cli(
        ["codex", "app-server", "session", "turns", "--project", str(proj_a), tid_tool, "--items-view", "full"],
        env=fixture.env,
        cwd=proj_a,
    )
    for res in (cli_turns_default, cli_turns_summary, cli_turns_full):
        assert res.returncode == 0, res.stderr
    cli_default_data = json.loads(cli_turns_default.stdout)["result"]["data"]
    cli_summary_data = json.loads(cli_turns_summary.stdout)["result"]["data"]
    cli_full_data = json.loads(cli_turns_full.stdout)["result"]["data"]
    assert cli_default_data == native_default
    assert cli_summary_data == native_summary
    assert cli_full_data == native_full
    assert len(cli_full_data[0]["items"]) > len(cli_default_data[0]["items"])

    # Positive & Negative: items.read 100-item bound vs >100 items on native endpoint and harnctl.
    ids_100 = [first_item_id] + [f"missing-item-{i}" for i in range(99)]
    ids_101 = [first_item_id] + [f"missing-item-{i}" for i in range(100)]
    [native_read_100, native_read_101] = call_app_server_raw(
        fixture.env,
        proj_a,
        [
            ("thread/items/read", {"threadId": tid_a, "turnId": turn_a1, "itemIds": ids_100}),
            ("thread/items/read", {"threadId": tid_a, "turnId": turn_a1, "itemIds": ids_101}),
        ],
        experimental=True,
    )
    assert "result" in native_read_100, native_read_100
    assert [e["item"]["id"] for e in native_read_100["result"]["data"]] == [first_item_id]
    assert "error" in native_read_101, native_read_101
    assert native_read_101["error"]["code"] == -32600, native_read_101
    assert "itemIds must contain 1 to 100 IDs" in native_read_101["error"]["message"], native_read_101

    item_args_100 = [arg for item_id in ids_100 for arg in ("--item", item_id)]
    cli_read_100 = run_cli(
        [
            "codex", "app-server", "session", "items", "read",
            "--project", str(proj_a), tid_a, "--turn", turn_a1,
            *item_args_100, "--experimental",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert cli_read_100.returncode == 0, cli_read_100.stderr
    assert json.loads(cli_read_100.stdout)["result"]["data"] == native_read_100["result"]["data"]

    item_args_101 = [arg for item_id in ids_101 for arg in ("--item", item_id)]
    cli_read_101 = run_cli(
        [
            "codex", "app-server", "session", "items", "read",
            "--project", str(proj_a), tid_a, "--turn", turn_a1,
            *item_args_101, "--experimental",
        ],
        env=fixture.env,
        cwd=proj_a,
    )
    assert cli_read_101.returncode != 0 and not cli_read_101.stdout
    assert "expected 1 to 100 --item IDs" in cli_read_101.stderr, cli_read_101.stderr

    # Confirm trace file contains observed receipts for all three bindings.
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert turns_p1_json["meta"] in lines
    assert items_p1_json["meta"] in lines
    assert read_json["meta"] in lines
