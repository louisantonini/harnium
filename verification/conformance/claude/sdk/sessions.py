"""Compare SDK metadata with a real, isolated Claude print session."""

MEMBERS = ['session.info', 'session.messages', 'session.subagent-messages', 'session.subagents', 'sessions.list']
REQUIRES = ["sdk"]

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import Messages, harnctl


class SubagentMessages(Messages):
    def tool_request(self, body):
        last_user = ""
        for msg in reversed(body.get("messages", [])):
            if msg.get("role") == "user":
                last_user = json.dumps(msg.get("content", ""))
                break
        if "tool_result" in last_user:
            return None
        if "sdk-subagent-probe" in last_user:
            return "Agent", dict(
                description="probe worker",
                prompt="subagent-turn-jasmine",
                subagent_type="general-purpose",
            )
        if "sdk-nested-probe" in last_user:
            return "Agent", dict(
                description="nested child",
                prompt="sdk-child-spawn-gc",
                subagent_type="general-purpose",
                run_in_background=False,
            )
        if "sdk-child-spawn-gc" in last_user:
            return "Agent", dict(
                description="nested grandchild",
                prompt="sdk-grandchild-turn",
                subagent_type="general-purpose",
                run_in_background=False,
            )
        if "sdk-send-to:" in last_user:
            match = re.search(r"sdk-send-to:([A-Za-z0-9_-]+)", last_user)
            if match:
                return "SendMessage", dict(
                    to=match.group(1),
                    message="sdk-followup-message",
                    summary="followup",
                )
        return None


def check(home, port, package):
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")

    def run(*cmd, cwd=home):
        return subprocess.run(cmd, stdin=subprocess.DEVNULL, env=env, cwd=cwd, timeout=20,
                              text=True, capture_output=True)

    def cli(*args):
        p = run(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr)
        record = json.loads(p.stdout)
        if args[0] == "sdk":
            assert record["meta"]["implementation"] == "sdk"
        return record["result"]

    def native_sdk(fn_name, *fn_args):
        script = (
            'import {pathToFileURL} from "node:url";\n'
            'const [entry, fn, raw] = process.argv.slice(1);\n'
            'const mod = await import(pathToFileURL(entry).href);\n'
            'const args = JSON.parse(raw);\n'
            'const res = await mod[fn](...args);\n'
            'if (fn === "getSessionMessages" || fn === "getSubagentMessages") {\n'
            '  for (const r of res ?? []) if (r.type === "system" && r.message === undefined) r.message = null;\n'
            '}\n'
            'process.stdout.write(JSON.stringify(res ?? null));\n'
        )
        p = run("node", "--input-type=module", "--eval", script, "--", str(Path(package) / "sdk.mjs"), fn_name, json.dumps(list(fn_args)))
        assert p.returncode == 0, (fn_name, p.stderr)
        return json.loads(p.stdout)

    assert cli("bindings")["interfaces"]["sdk"]["session.info"]["available"] is None
    assert cli("bindings")["interfaces"]["sdk"]["session.messages"]["available"] is None
    assert cli("bindings")["interfaces"]["sdk"]["session.subagents"]["available"] is None
    assert cli("bindings")["interfaces"]["sdk"]["session.subagent-messages"]["available"] is None
    caps = cli("bindings", "--sdk", package)
    assert caps["interfaces"]["sdk"]["session.info"]["available"] is True
    assert caps["interfaces"]["sdk"]["session.messages"]["available"] is True
    assert caps["interfaces"]["sdk"]["session.subagents"]["available"] is True
    assert caps["interfaces"]["sdk"]["session.subagent-messages"]["available"] is True
    list_inputs = {i["name"] for i in caps["interfaces"]["sdk"]["sessions.list"]["contract"]["inputs"]}
    assert list_inputs == {"sdk", "project", "limit", "offset", "include-worktrees", "exclude-programmatic"}
    args = ["--project", home, "--sdk", package]
    assert cli("sdk", "listSessions", *args) == []
    result = run("claude", "-p", "--output-format", "json", "sdk-test-orchid")
    assert result.returncode == 0, result.stderr
    sid = json.loads(result.stdout)["session_id"]
    row, = cli("sdk", "listSessions", *args)
    assert row["sessionId"] == sid and "sdk-test-orchid" in row["summary"]
    assert [row] == native_sdk("listSessions", {"dir": str(home), "includeWorktrees": False})
    info = cli("sdk", "getSessionInfo", sid, *args)
    assert info["sessionId"] == sid and info["summary"] == row["summary"]
    assert info == native_sdk("getSessionInfo", sid, {"dir": str(home)})
    turn2 = run("claude", "--resume", sid, "-p", "--output-format", "json", "sdk-test-cedar")
    assert turn2.returncode == 0, turn2.stderr
    assert json.loads(turn2.stdout)["session_id"] == sid
    messages = cli("sdk", "getSessionMessages", sid, *args)
    assert messages == native_sdk("getSessionMessages", sid, {"dir": str(home)})
    assert [m["type"] for m in messages] == ["user", "assistant", "user", "assistant"], messages
    assert all(m["session_id"] == sid and m["uuid"] for m in messages)
    assert all(m["parent_tool_use_id"] is None and m["parent_agent_id"] is None for m in messages)
    assert "sdk-test-orchid" in json.dumps(messages[0]["message"])
    assert "local-ok" in json.dumps(messages[1]["message"])
    assert "sdk-test-cedar" in json.dumps(messages[2]["message"])
    assert "local-ok" in json.dumps(messages[3]["message"])
    first_two = cli("sdk", "getSessionMessages", sid, "--limit", "2", *args)
    next_two = cli("sdk", "getSessionMessages", sid, "--offset", "2", "--limit", "2", *args)
    assert first_two + next_two == messages
    transcript, = (config / "projects").glob(f"*/{sid}.jsonl")
    boundary = dict(type="system", subtype="compact_boundary", sessionId=sid,
                    uuid="fc2837aa-4459-40ea-9945-65831edce971",
                    timestamp="2026-12-19T13:00:00Z")
    rows = [json.loads(line) for line in transcript.read_text().splitlines()]
    index = next(i for i, row in enumerate(rows) if row.get("uuid") == messages[-1]["uuid"])
    boundary["parentUuid"] = rows[index]["parentUuid"]
    rows[index]["parentUuid"] = boundary["uuid"]
    rows.insert(index, boundary)
    transcript.write_text("".join(json.dumps(row) + "\n" for row in rows))
    with_system = cli("sdk", "getSessionMessages", sid, "--include-system-messages", *args)
    assert with_system == native_sdk("getSessionMessages", sid, {"dir": str(home), "includeSystemMessages": True})
    assert any(m["uuid"] == boundary["uuid"] and m["message"] is None for m in with_system), [m["type"] for m in with_system]
    assert [m for m in with_system if m["type"] in ("user", "assistant")] == messages
    assert cli("sdk", "listSubagents", sid, *args) == []
    sub_run = run("claude", "-p", "--tools", "Agent", "--allowedTools", "Agent",
                  "--output-format", "json", "sdk-subagent-probe")
    assert sub_run.returncode == 0, sub_run.stderr
    sub_sid = json.loads(sub_run.stdout)["session_id"]
    agent_id, = cli("sdk", "listSubagents", sub_sid, *args)
    assert [agent_id] == native_sdk("listSubagents", sub_sid, {"dir": str(home)})
    assert isinstance(agent_id, str) and agent_id
    sub_messages = cli("sdk", "getSubagentMessages", sub_sid, agent_id, *args)
    assert sub_messages == native_sdk("getSubagentMessages", sub_sid, agent_id, {"dir": str(home)})
    assert [m["type"] for m in sub_messages] == ["user", "assistant"], sub_messages
    assert all(m["session_id"] == sub_sid and m["uuid"] for m in sub_messages)
    assert all(m["parent_tool_use_id"] == "toolu_probe" and m["parent_agent_id"] is None for m in sub_messages)
    assert "subagent-turn-jasmine" in json.dumps(sub_messages[0]["message"])
    assert "local-ok" in json.dumps(sub_messages[1]["message"])
    sub_first = cli("sdk", "getSubagentMessages", sub_sid, agent_id, "--limit", "1", *args)
    sub_second = cli("sdk", "getSubagentMessages", sub_sid, agent_id, "--offset", "1", "--limit", "1", *args)
    assert sub_first + sub_second == sub_messages
    all_home = cli("sdk", "listSessions", *args)
    assert len(all_home) == 2 and {r["sessionId"] for r in all_home} == {sid, sub_sid}
    assert cli("sdk", "listSessions", "--limit", "1", *args) == all_home[:1]
    assert cli("sdk", "listSessions", "--offset", "1", "--limit", "1", *args) == all_home[1:2]
    assert cli("sdk", "listSessions", "--offset", "1", *args) == all_home[1:]
    assert cli("sdk", "listSessions", "--offset", "0", *args) == all_home
    assert cli("sdk", "listSessions", "--offset", "10", *args) == []
    assert cli("sdk", "listSessions", "--exclude-programmatic", *args) == []
    repo = home / "repo"
    repo.mkdir()
    assert run("git", "init", "-b", "main", cwd=repo).returncode == 0
    (repo / "README.md").write_text("worktree probe\n")
    assert run("git", "add", "README.md", cwd=repo).returncode == 0
    assert run("git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
               "commit", "-m", "init", cwd=repo).returncode == 0
    wt = home / "wt"
    assert run("git", "worktree", "add", str(wt), "-b", "wt-branch", cwd=repo).returncode == 0
    repo_run = run("claude", "-p", "--output-format", "json", "sdk-repo-main", cwd=repo)
    assert repo_run.returncode == 0, repo_run.stderr
    repo_sid = json.loads(repo_run.stdout)["session_id"]
    wt_run = run("claude", "-p", "--output-format", "json", "sdk-repo-worktree", cwd=wt)
    assert wt_run.returncode == 0, wt_run.stderr
    wt_sid = json.loads(wt_run.stdout)["session_id"]
    repo_args = ["--project", repo, "--sdk", package]
    repo_only = cli("sdk", "listSessions", *repo_args)
    assert [r["sessionId"] for r in repo_only] == [repo_sid]
    with_wt = cli("sdk", "listSessions", "--include-worktrees", *repo_args)
    assert len(with_wt) == 2 and {r["sessionId"] for r in with_wt} == {repo_sid, wt_sid}
    wt_page1 = cli("sdk", "listSessions", "--include-worktrees", "--limit", "1", *repo_args)
    wt_page2 = cli("sdk", "listSessions", "--include-worktrees", "--offset", "1", "--limit", "1", *repo_args)
    assert wt_page1 + wt_page2 == with_wt
    assert cli("sdk", "listSessions", "--include-worktrees", "--exclude-programmatic", *repo_args) == []
    nested_run = run("claude", "-p", "--tools", "Agent,SendMessage", "--allowedTools", "Agent,SendMessage",
                     "--output-format", "json", "sdk-nested-probe")
    assert nested_run.returncode == 0, nested_run.stderr
    nested_sid = json.loads(nested_run.stdout)["session_id"]
    nested_ids = cli("sdk", "listSubagents", nested_sid, *args)
    assert len(nested_ids) == 2 and len(set(nested_ids)) == 2, nested_ids
    by_id = {aid: cli("sdk", "getSubagentMessages", nested_sid, aid, *args) for aid in nested_ids}
    child_id = next(aid for aid, msgs in by_id.items() if all(m["parent_agent_id"] is None for m in msgs))
    grandchild_id = next(aid for aid, msgs in by_id.items() if aid != child_id)
    child_msgs = by_id[child_id]
    grandchild_msgs = by_id[grandchild_id]
    assert [m["type"] for m in child_msgs] == ["user", "assistant", "user", "assistant"], child_msgs
    assert "sdk-child-spawn-gc" in json.dumps(child_msgs[0]["message"])
    assert all(m["session_id"] == nested_sid and m["parent_tool_use_id"] == "toolu_probe" and m["parent_agent_id"] is None for m in child_msgs)
    assert cli("sdk", "getSubagentMessages", nested_sid, child_id, "--limit", "2", *args) + cli(
        "sdk", "getSubagentMessages", nested_sid, child_id, "--offset", "2", "--limit", "2", *args
    ) == child_msgs
    assert [m["type"] for m in grandchild_msgs] == ["user", "assistant"], grandchild_msgs
    assert "sdk-grandchild-turn" in json.dumps(grandchild_msgs[0]["message"])
    assert all(
        m["session_id"] == nested_sid and m["parent_tool_use_id"] == "toolu_probe" and m["parent_agent_id"] == child_id
        for m in grandchild_msgs
    )
    assert cli("sdk", "getSubagentMessages", nested_sid, grandchild_id, "--limit", "1", *args) + cli(
        "sdk", "getSubagentMessages", nested_sid, grandchild_id, "--offset", "1", "--limit", "1", *args
    ) == grandchild_msgs
    parent_msgs = cli("sdk", "getSessionMessages", nested_sid, *args)
    assert [m["type"] for m in parent_msgs] == ["user", "assistant", "user", "assistant"], parent_msgs
    assert all(m["parent_tool_use_id"] is None and m["parent_agent_id"] is None for m in parent_msgs)
    assert "sdk-grandchild-turn" not in json.dumps(parent_msgs)
    followup_run = run("claude", "-p", "--resume", nested_sid, "--tools", "Agent,SendMessage",
                       "--allowedTools", "Agent,SendMessage", "--output-format", "json", "--", f"sdk-send-to:{child_id}")
    assert followup_run.returncode == 0, followup_run.stderr
    assert json.loads(followup_run.stdout)["session_id"] == nested_sid
    child_after = cli("sdk", "getSubagentMessages", nested_sid, child_id, *args)
    assert child_after == native_sdk("getSubagentMessages", nested_sid, child_id, {"dir": str(home)})
    # Native SDK getSubagentMessages walks one parentUuid chain from the final entry, so a SendMessage
    # follow-up branching off child_msgs[2] drops child_msgs[3] in SDK output while JSONL keeps all 6.
    child_jsonl, = (config / "projects").glob(f"*/{nested_sid}/subagents/agent-{child_id}.jsonl")
    disk_rows = [json.loads(line) for line in child_jsonl.read_text().splitlines() if line.strip()]
    disk_conv = [r for r in disk_rows if r.get("type") in ("user", "assistant")]
    assert len(child_msgs) == 4 and len(disk_conv) == 6
    assert disk_conv[3]["uuid"] == child_msgs[3]["uuid"]
    assert disk_conv[4]["parentUuid"] == disk_conv[3]["parentUuid"]
    by_uuid = {r["uuid"]: r for r in disk_rows if "uuid" in r}
    anc = by_uuid[disk_conv[4]["parentUuid"]]
    while anc.get("type") not in ("user", "assistant"):
        anc = by_uuid[anc["parentUuid"]]
    assert anc["uuid"] == child_msgs[2]["uuid"]
    assert [m["uuid"] for m in child_after] == [m["uuid"] for m in child_msgs[:3]] + [disk_conv[4]["uuid"], disk_conv[5]["uuid"]]
    assert "sdk-followup-message" in json.dumps(child_after[-2]["message"])
    assert child_after[-2]["parent_agent_id"] is None and child_after[-1]["parent_agent_id"] is None
    assert child_after[-1]["type"] == "assistant"
    half = len(child_after) // 2
    assert cli("sdk", "getSubagentMessages", nested_sid, child_id, "--limit", str(half), *args) + cli(
        "sdk", "getSubagentMessages", nested_sid, child_id, "--offset", str(half), "--limit", str(len(child_after) - half), *args
    ) == child_after
    other = home / "other"
    for command in [
        ("git", "init", "-q"),
        ("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
         "commit", "--allow-empty", "-qm", "fixture"),
        ("git", "worktree", "add", "--detach", str(other)),
    ]:
        proc = run(*command)
        assert not proc.returncode, proc.stderr
    assert cli("sdk", "listSessions", "--sdk", package, "--project", other) == []
    assert run(*harnctl, "sdk", "getSessionInfo", wt_sid, *repo_args).returncode
    assert run(*harnctl, "sdk", "listSessions", "--sdk", package).returncode
    assert run(*harnctl, "sdk", "listSessions", "--project", home).returncode
    assert run(*harnctl, "sdk", "getSessionInfo", sid, "--sdk", package, "--project", other).returncode
    assert run(*harnctl, "sdk", "getSessionMessages", sid, "--sdk", package, "--project", other).returncode
    assert run(*harnctl, "sdk", "getSessionMessages", sid, "--sdk", package).returncode
    assert run(*harnctl, "sdk", "listSubagents", sub_sid, "--sdk", package, "--project", other).returncode
    assert run(*harnctl, "sdk", "listSubagents", sub_sid, "--sdk", package).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, agent_id, "--sdk", package, "--project", other).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, agent_id, "--sdk", package).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sid, agent_id, *args).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sid, child_id, *args).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sid, grandchild_id, *args).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, grandchild_id, *args).returncode
    assert run(*harnctl, "sdk", "listSubagents", child_id, *args).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", child_id, grandchild_id, *args).returncode
    assert run(*harnctl, "sdk", "listSubagents", nested_sid, "--sdk", package, "--project", other).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", nested_sid, grandchild_id, "--sdk", package, "--project", other).returncode
    for bad in ("../not-an-id", "99999999-1111-4333-8444-555555555555"):
        assert run(*harnctl, "sdk", "getSessionInfo", bad, *args).returncode
        assert run(*harnctl, "sdk", "getSessionMessages", bad, *args).returncode
        assert run(*harnctl, "sdk", "listSubagents", bad, *args).returncode
        assert run(*harnctl, "sdk", "getSubagentMessages", bad, agent_id, *args).returncode
    for bad_agent in ("../escape", "missing-agent-id"):
        assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, bad_agent, *args).returncode
    for bad_opt in (("--limit", "0"), ("--limit=-1",), ("--limit", "abc"), ("--offset=-1",), ("--offset", "abc")):
        assert run(*harnctl, "sdk", "listSessions", *bad_opt, *args).returncode
        assert run(*harnctl, "sdk", "getSessionMessages", sid, *bad_opt, *args).returncode
        assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, agent_id, *bad_opt, *args).returncode
    (other / "package.json").write_text((package / "package.json").read_text())
    (other / "sdk.mjs").write_text('import {writeFileSync} from "node:fs";writeFileSync("unexpected","ran")')
    bad_caps = cli("bindings", "--sdk", other)["interfaces"]["sdk"]
    assert bad_caps["sessions.list"]["available"] is False
    assert bad_caps["session.messages"]["available"] is False
    assert bad_caps["session.subagents"]["available"] is False
    assert bad_caps["session.subagent-messages"]["available"] is False
    assert run(*harnctl, "sdk", "listSessions", "--sdk", other, "--project", home).returncode
    assert run(*harnctl, "sdk", "getSessionMessages", sid, "--sdk", other, "--project", home).returncode
    assert run(*harnctl, "sdk", "listSubagents", sub_sid, "--sdk", other, "--project", home).returncode
    assert run(*harnctl, "sdk", "getSubagentMessages", sub_sid, agent_id, "--sdk", other, "--project", home).returncode
    assert not (home / "unexpected").exists()
    print("Agent SDK matched session metadata, messages, subagents, subagent messages, project isolation and package checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), SubagentMessages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port, Path(sys.argv[3]).resolve(strict=True))
        finally:
            server.shutdown()
