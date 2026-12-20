"""Scoped Codex persisted session listing and reading verification over disposable stdio App Server."""

MEMBERS = ['session.thread.list', 'session.thread.read']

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


def create_app_server_session(env, project, prompt_text, *, revert=False):
    """Create one real persisted interactive thread+turn using codex app-server against local mock."""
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

        def turn(text):
            started_turn = call("turn/start", {"threadId": thread_id, "input": [{"type": "text", "text": text}]})
            turn_id = started_turn["turn"]["id"]
            for line in proc.stdout:
                msg = json.loads(line)
                if msg.get("method") == "turn/completed" and msg["params"]["turn"]["id"] == turn_id:
                    assert msg["params"]["turn"]["status"] == "completed"
                    return turn_id
            raise RuntimeError("EOF waiting for turn/completed")

        turn(prompt_text)
        if revert:
            before = turn("discard this turn")
            updated = call("thread/revert", {"threadId": thread_id, "beforeTurnId": before})["thread"]
            assert updated["id"] == thread_id
            assert updated["path"] != started["thread"]["path"]
            turn("continue after revert")
            return thread_id, updated["path"]
        return thread_id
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


def create_exec_session(fixture, project, prompt_text):
    """Create one real persisted exec-sourced session via codex exec --json."""
    proc = subprocess.run(
        [
            "codex",
            "cli",
            "exec",
            "--json",
            "--skip-git-repo-check",
            "-C",
            str(project),
            prompt_text,
        ],
        cwd=project,
        env=fixture.env,
        timeout=30,
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 0, (proc.stdout, proc.stderr)
    for line in proc.stdout.splitlines():
        if not line.strip():
            continue
        event = json.loads(line)
        if event.get("type") == "thread.started":
            return event["thread_id"]
    raise AssertionError(f"codex exec did not emit thread.started: {proc.stdout}")


# Real Codex persisted session list & read in an isolated fixture.
with codex_fixture.CodexFixture() as fixture:
    proj_a = fixture.root / "proj-a"
    proj_b = fixture.root / "proj-b"
    proj_empty = fixture.root / "proj-empty"
    proj_a_link = fixture.root / "proj-a-link"
    regular_file = fixture.root / "not-a-dir.txt"
    for d in (proj_a, proj_b, proj_empty):
        d.mkdir()
    proj_a_link.symlink_to(proj_a)
    regular_file.write_text("file")

    # Queue deterministic local fake Responses replies (no external traffic).
    fixture.server.queue_text("alpha-reply-1")
    tid_a1 = create_app_server_session(fixture.env, proj_a, "alpha first prompt")

    fixture.server.queue_text("alpha-reply-2")
    tid_a2 = create_app_server_session(fixture.env, proj_a, "alpha second prompt")

    fixture.server.queue_text("exec-reply-1")
    tid_a_exec = create_exec_session(fixture, proj_a, "alpha exec prompt")

    fixture.server.queue_text("beta-secret-reply")
    tid_b1 = create_app_server_session(fixture.env, proj_b, "beta secret prompt")

    assert not fixture.server.unexpected_requests, fixture.server.unexpected_requests

    trace_file = trace_arg if trace_arg is not None else fixture.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output and no trace on --help.
    list_help = run_cli(["codex", "--trace", "app-server", "session", "list", "--help"], env=fixture.env, cwd=proj_a)
    assert list_help.returncode == 0, list_help.stderr
    assert "--project <DIR>" in list_help.stdout
    assert not list_help.stderr

    read_help = run_cli(["codex", "--trace", "app-server", "session", "read", "--help"], env=fixture.env, cwd=proj_a)
    assert read_help.returncode == 0, read_help.stderr
    assert "--project <DIR>" in read_help.stdout
    assert "<THREAD_ID>" in read_help.stdout
    assert "--include-turns" in read_help.stdout
    assert not read_help.stderr

    # Capabilities discovery advertises both operations accurately.
    caps = run_cli(["codex", "bindings"], env=fixture.env, cwd=proj_a)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server session list"] == "session.thread.list"
    assert caps_res["commands"]["app-server session read"] == "session.thread.read"
    for op_name in ("session.thread.list", "session.thread.read"):
        entry = caps_res["interfaces"]["app-server"][op_name]
        assert entry["implemented"] is True, op_name
        assert entry["available"] is True, op_name
        assert entry["requires_instance"] is False, op_name
        assert entry["implementation"]["mechanism"] == "stdio", op_name

    # Positive: list proj_a (interactive sources by default -> {tid_a1, tid_a2}, no tid_b1, no tid_a_exec).
    listed_a = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "session", "list", "--project", str(proj_a)],
        env=fixture.env,
        cwd=proj_b,  # intentionally different cwd from --project
    )
    assert listed_a.returncode == 0, listed_a.stderr
    listed_a_json = json.loads(listed_a.stdout)
    assert listed_a_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="session.thread.list",
        implementation="app-server",
        outcome="observed",
    )
    ids_a = {row["id"] for row in listed_a_json["result"]["data"]}
    assert ids_a == {tid_a1, tid_a2}, ids_a
    assert all(row["cwd"] == str(proj_a) for row in listed_a_json["result"]["data"])

    # Positive: symlinked --project resolves to canonical proj_a.
    listed_link = run_cli(
        ["codex", "app-server", "session", "list", "--project", str(proj_a_link)],
        env=fixture.env,
        cwd=proj_empty,
    )
    assert listed_link.returncode == 0, listed_link.stderr
    assert {row["id"] for row in json.loads(listed_link.stdout)["result"]["data"]} == {tid_a1, tid_a2}

    # Positive: pagination with --limit 1 and --cursor.
    page1 = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "list",
            "--project",
            str(proj_a),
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
    assert page1.returncode == 0, page1.stderr
    p1 = json.loads(page1.stdout)["result"]
    assert len(p1["data"]) == 1
    assert p1["nextCursor"], p1
    page2 = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "list",
            "--project",
            str(proj_a),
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
    assert page2.returncode == 0, page2.stderr
    p2 = json.loads(page2.stdout)["result"]
    assert len(p2["data"]) == 1
    assert {p1["data"][0]["id"], p2["data"][0]["id"]} == {tid_a1, tid_a2}

    # Positive: --source-kind exec returns the exec-sourced thread in proj_a.
    listed_exec = run_cli(
        ["codex", "app-server", "session", "list", "--project", str(proj_a), "--source-kind", "exec"],
        env=fixture.env,
        cwd=proj_a,
    )
    assert listed_exec.returncode == 0, listed_exec.stderr
    assert [row["id"] for row in json.loads(listed_exec.stdout)["result"]["data"]] == [tid_a_exec]

    # Positive: --search filters by title/preview.
    searched = run_cli(
        ["codex", "app-server", "session", "list", "--project", str(proj_a), "--search", "alpha first"],
        env=fixture.env,
        cwd=proj_a,
    )
    assert searched.returncode == 0, searched.stderr
    assert [row["id"] for row in json.loads(searched.stdout)["result"]["data"]] == [tid_a1]

    # Positive: proj_b only sees tid_b1; empty project sees [].
    listed_b = run_cli(["codex", "app-server", "session", "list", "--project", str(proj_b)], env=fixture.env, cwd=proj_a)
    assert listed_b.returncode == 0, listed_b.stderr
    assert [row["id"] for row in json.loads(listed_b.stdout)["result"]["data"]] == [tid_b1]

    listed_empty = run_cli(["codex", "app-server", "session", "list", "--project", str(proj_empty)], env=fixture.env, cwd=proj_a)
    assert listed_empty.returncode == 0, listed_empty.stderr
    assert json.loads(listed_empty.stdout)["result"]["data"] == []

    # Positive: session read (metadata-only by default).
    read_meta = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "session", "read", "--project", str(proj_a), tid_a1],
        env=fixture.env,
        cwd=proj_b,
    )
    assert read_meta.returncode == 0, read_meta.stderr
    read_meta_json = json.loads(read_meta.stdout)
    assert read_meta_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="session.thread.read",
        implementation="app-server",
        outcome="observed",
    )
    assert read_meta_json["result"]["thread"]["id"] == tid_a1
    assert read_meta_json["result"]["thread"]["cwd"] == str(proj_a)
    assert read_meta_json["result"]["thread"]["turns"] == []

    # Positive: session read with --include-turns returns full turn history.
    read_turns = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_a), tid_a1, "--include-turns"],
        env=fixture.env,
        cwd=proj_b,
    )
    assert read_turns.returncode == 0, read_turns.stderr
    turns = json.loads(read_turns.stdout)["result"]["thread"]["turns"]
    assert len(turns) >= 1, turns
    turns_blob = json.dumps(turns)
    assert "alpha first prompt" in turns_blob and "alpha-reply-1" in turns_blob, turns_blob

    # Positive: session read via symlinked --project and for exec-sourced thread in proj_a.
    read_link = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_a_link), tid_a1],
        env=fixture.env,
        cwd=proj_empty,
    )
    assert read_link.returncode == 0, read_link.stderr
    assert json.loads(read_link.stdout)["result"]["thread"]["id"] == tid_a1

    read_exec = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_a), tid_a_exec, "--include-turns"],
        env=fixture.env,
        cwd=proj_a,
    )
    assert read_exec.returncode == 0, read_exec.stderr
    assert json.loads(read_exec.stdout)["result"]["thread"]["id"] == tid_a_exec

    # Negative: cross-project read MUST be blocked without leaking target thread data or path.
    for extra in ([], ["--include-turns"]):
        cross = run_cli(
            ["codex", "app-server", "session", "read", "--project", str(proj_a), tid_b1, *extra],
            env=fixture.env,
            cwd=proj_a,
        )
        assert cross.returncode != 0, cross.stdout
        assert not cross.stdout
        assert "does not belong to the requested project" in cross.stderr, cross.stderr
        assert str(proj_b) not in cross.stderr
        assert "beta secret" not in cross.stderr
        assert "beta-secret-reply" not in cross.stderr

    cross_rev = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_b), tid_a1],
        env=fixture.env,
        cwd=proj_b,
    )
    assert cross_rev.returncode != 0 and not cross_rev.stdout
    assert "does not belong to the requested project" in cross_rev.stderr

    # Negative: subdirectory of proj_a is not the exact project directory.
    proj_a_sub = proj_a / "nested"
    proj_a_sub.mkdir()
    listed_sub = run_cli(
        ["codex", "app-server", "session", "list", "--project", str(proj_a_sub)],
        env=fixture.env,
        cwd=proj_a_sub,
    )
    assert listed_sub.returncode == 0, listed_sub.stderr
    assert json.loads(listed_sub.stdout)["result"]["data"] == []
    read_sub = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_a_sub), tid_a1],
        env=fixture.env,
        cwd=proj_a_sub,
    )
    assert read_sub.returncode != 0 and not read_sub.stdout
    assert "does not belong to the requested project" in read_sub.stderr

    # Negative: non-existent valid UUID thread ID fails cleanly.
    missing_tid = "019a0000-0000-7000-8000-000000000000"
    missing_read = run_cli(
        ["codex", "app-server", "session", "read", "--project", str(proj_a), missing_tid],
        env=fixture.env,
        cwd=proj_a,
    )
    assert missing_read.returncode != 0 and not missing_read.stdout

    # Negative: invalid inputs (missing --project, non-existent/file project, partial/uppercase/bad IDs, bad flags).
    for bad in (
        ["app-server", "session", "list"],
        ["app-server", "session", "list", "--project", str(fixture.root / "missing-dir")],
        ["app-server", "session", "list", "--project", str(regular_file)],
        ["app-server", "session", "list", "--project", str(proj_a), "--limit", "0"],
        ["app-server", "session", "list", "--project", str(proj_a), "--limit", "abc"],
        ["app-server", "session", "list", "--project", str(proj_a), "--cursor", ""],
        ["app-server", "session", "list", "--project", str(proj_a), "--search", "   "],
        ["app-server", "session", "list", "--project", str(proj_a), "--sort-key", "invalid"],
        ["app-server", "session", "list", "--project", str(proj_a), "--sort-direction", "sideways"],
        ["app-server", "session", "list", "--project", str(proj_a), "--source-kind", "invalid"],
        ["app-server", "session", "read", tid_a1],
        ["app-server", "session", "read", "--project", str(proj_a)],
        ["app-server", "session", "read", "--project", str(proj_a), tid_a1[:8]],
        ["app-server", "session", "read", "--project", str(proj_a), tid_a1.upper()],
        ["app-server", "session", "read", "--project", str(proj_a), "not-a-uuid"],
        ["app-server", "session", "read", "--project", str(fixture.root / "missing-dir"), tid_a1],
        ["app-server", "session", "read", "--project", str(regular_file), tid_a1],
    ):
        res = run_cli(["codex", *bad], env=fixture.env, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

    # Confirm trace file contains both observed receipts.
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert listed_a_json["meta"] in lines
    assert read_meta_json["meta"] in lines

    # One stable thread ID spans two real rollouts after a revert.
    project = fixture.root / "reverted"
    project.mkdir()
    fixture.server.queue_text("retained")
    fixture.server.queue_text("discarded")
    fixture.server.queue_text("continued")
    tid, current_path = create_app_server_session(fixture.env, project, "retained prompt", revert=True)
    command = ["codex", "app-server", "session", "list", "--project", str(project), "--all-providers", "--sort-key", "updated_at"]
    regular = run_cli(command, env=fixture.env, cwd=proj_b)
    assert regular.returncode == 0, regular.stderr
    rows = json.loads(regular.stdout)["result"]["data"]
    assert len({r["path"] for r in rows if r["id"] == tid}) == 2, rows
    indexed = run_cli([*command, "--use-state-db-only"], env=fixture.env, cwd=proj_b)
    assert indexed.returncode == 0, indexed.stderr
    row, = json.loads(indexed.stdout)["result"]["data"]
    assert (row["id"], row["path"], row["cwd"]) == (tid, current_path, str(project))
