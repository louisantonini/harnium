"""Compare SDK metadata with a real, isolated Claude print session."""

MEMBERS = ['session.info', 'session.messages', 'session.subagent-messages', 'session.subagents', 'sessions.list']
REQUIRES = ["sdk"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, harnctl


class SubagentMessages(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "sdk-subagent-probe" in conversation and "tool_result" not in conversation:
            return "Agent", dict(
                description="probe worker",
                prompt="subagent-turn-jasmine",
                subagent_type="general-purpose",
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
    info = cli("sdk", "getSessionInfo", sid, *args)
    assert info["sessionId"] == sid and info["summary"] == row["summary"]
    turn2 = run("claude", "--resume", sid, "-p", "--output-format", "json", "sdk-test-cedar")
    assert turn2.returncode == 0, turn2.stderr
    assert json.loads(turn2.stdout)["session_id"] == sid
    messages = cli("sdk", "getSessionMessages", sid, *args)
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
    assert any(m["uuid"] == boundary["uuid"] and m["message"] is None for m in with_system), [m["type"] for m in with_system]
    assert [m for m in with_system if m["type"] in ("user", "assistant")] == messages
    assert cli("sdk", "listSubagents", sid, *args) == []
    sub_run = run("claude", "-p", "--tools", "Agent", "--allowedTools", "Agent",
                  "--output-format", "json", "sdk-subagent-probe")
    assert sub_run.returncode == 0, sub_run.stderr
    sub_sid = json.loads(sub_run.stdout)["session_id"]
    agent_id, = cli("sdk", "listSubagents", sub_sid, *args)
    assert isinstance(agent_id, str) and agent_id
    sub_messages = cli("sdk", "getSubagentMessages", sub_sid, agent_id, *args)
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
