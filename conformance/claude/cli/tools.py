"""Integration checks for cli.tools and cli.tools.deny in a disposable Claude home."""

MEMBERS = ['cli.tools', 'cli.tools.deny']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests, harnctl


class ReadProbe(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "read-probe" in conversation and "tool_result" not in conversation:
            return "Read", dict(file_path=str(self.server.probe_file))
        return None


def tool_names(reqs):
    assert reqs, "no requests reached the local Messages endpoint"
    return {tool["name"] for tool in reqs[0].get("tools", []) if isinstance(tool, dict) and "name" in tool}


def tool_results(reqs):
    return [
        block
        for req in reqs
        for msg in req.get("messages", [])
        if isinstance(msg.get("content"), list)
        for block in msg["content"]
        if block.get("tool_use_id") == "toolu_probe"
    ]


def check(home, server):
    config = home / ".claude"
    config.mkdir()
    probe_file = home / "probe.txt"
    probe_file.write_text("SECRET_TOOL_PROBE_42\n")
    server.probe_file = probe_file

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args):
        return subprocess.run(
            args,
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    def cli(*args):
        p = invoke(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))["result"]
    assert caps["version_match"], caps["installed_version"]
    for key, param in (("cli.tools", "tools"), ("cli.tools.deny", "disallowed-tools")):
        ref = caps["reference"][key]
        assert (
            ref["implemented"] is True
            and ref["verified"] is True
            and ref["available"] is True
            and ref["parameter"] == param
        ), (key, ref)
    assert caps["reference"]["cli.tools.allow"]["implemented"] is False

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    # Baseline default tool set includes Read, Edit, Write, Bash.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--", "-p", "baseline probe")
    baseline = tool_names(requests)
    assert {"Read", "Edit", "Write", "Bash"}.issubset(baseline), sorted(baseline)

    # Positive: --tools "" removes all built-in tools.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--tools", "", "--", "-p", "empty tools probe")
    assert tool_names(requests) == set(), sorted(tool_names(requests))

    # Positive: --tools Read,Grep restricts to Read and Grep and removes Bash/Edit/Write.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--tools", "Read,Grep", "--", "-p", "subset probe")
    subset = tool_names(requests)
    assert {"Read", "Grep"}.issubset(subset), sorted(subset)
    assert subset.isdisjoint({"Bash", "Edit", "Write"}), sorted(subset)

    # Positive: --tools default preserves the default built-in set.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--tools=default", "--", "-p", "default probe")
    assert {"Read", "Edit", "Write", "Bash"}.issubset(tool_names(requests))

    # Positive: --disallowed-tools Bash,Edit removes Bash and Edit from offered tools.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--disallowed-tools", "Bash,Edit", "--", "-p", "deny probe")
    denied_set = tool_names(requests)
    assert {"Read", "Write"}.issubset(denied_set), sorted(denied_set)
    assert denied_set.isdisjoint({"Bash", "Edit"}), sorted(denied_set)

    # Positive: compose --tools default with --disallowed-tools Bash and positional prompt.
    requests.clear()
    assert "local-ok" in cli(
        "cli", "launch",
        "--model",
        "claude-sonnet-4-6",
        "--tools=default",
        "--disallowed-tools=Bash",
        "--",
        "positional-prompt",
        "-p",
    )
    composed = tool_names(requests)
    assert "claude-sonnet-4-6" in [r.get("model") for r in requests]
    assert {"Read", "Edit", "Write"}.issubset(composed) and "Bash" not in composed, sorted(composed)

    # Positive: runtime enforcement of scoped --disallowed-tools rule against control Read.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--tools", "Read,Grep", "--", "-p", "read-probe")
    control_results = tool_results(requests)
    assert control_results and not control_results[-1].get("is_error"), control_results
    assert "SECRET_TOOL_PROBE_42" in json.dumps(control_results[-1]), control_results

    requests.clear()
    assert "local-ok" in cli(
        "cli", "launch",
        "--tools",
        "Read,Grep",
        "--disallowed-tools",
        "Read(probe.txt)",
        "--",
        "-p",
        "read-probe",
    )
    scoped_tools = tool_names(requests)
    assert {"Read", "Grep"}.issubset(scoped_tools) and "Bash" not in scoped_tools, sorted(scoped_tools)
    blocked_results = tool_results(requests)
    assert blocked_results and blocked_results[-1].get("is_error"), blocked_results
    assert "denied" in json.dumps(blocked_results[-1]).lower(), blocked_results
    assert "SECRET_TOOL_PROBE_42" not in json.dumps(blocked_results[-1]), blocked_results

    # Positive: native -- passthrough still works when typed controls are not used.
    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--", "--tools", "Read", "-p", "native tools probe")
    native_tools = tool_names(requests)
    assert "Read" in native_tools and "Bash" not in native_tools, sorted(native_tools)

    requests.clear()
    assert "local-ok" in cli("cli", "launch", "--", "--disallowedTools", "Bash", "-p", "native deny probe")
    assert "Bash" not in tool_names(requests)

    # Negative: rejected inputs, duplicates, conflicts, and auto-approval fail before launch.
    for bad in (
        ("--tools", " "),
        ("--tools", "Read Grep"),
        ("--tools", "Read,Read"),
        ("--tools", "default,Read"),
        ("--tools", "Read", "--tools", "Grep", "--", "-p", "probe"),
        ("--tools", "Read", "--", "--tools", "Grep", "-p", "probe"),
        ("--tools", "Read", "--", "--tools=Grep", "-p", "probe"),
        ("--tools", "Read", "--", "--allowedTools", "Read", "-p", "probe"),
        ("--tools", "Read", "--", "--allowed-tools=Read", "-p", "probe"),
        ("--tools", "Read", "--", "--dangerously-skip-permissions", "-p", "probe"),
        ("--tools", "Read", "--", "--allow-dangerously-skip-permissions", "-p", "probe"),
        ("--tools", "Read", "--", "--permission-mode", "bypassPermissions", "-p", "probe"),
        ("--tools", "Read", "--", "--permission-mode=auto", "-p", "probe"),
        ("--tools", "Read", "--", "--permission-mode=acceptEdits", "-p", "probe"),
        ("--tools", "Read", "--", "--restricted", "-p", "probe"),
        ("--disallowed-tools", ""),
        ("--disallowed-tools", "Bash Edit"),
        ("--disallowed-tools", "Bash()"),
        ("--disallowed-tools", "Bash,Bash"),
        ("--disallowed-tools", "Bash", "--disallowed-tools", "Edit", "--", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--disallowedTools", "Edit", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--disallowedTools=Edit", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--disallowed-tools", "Edit", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--allowedTools", "Write", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--dangerously-skip-permissions", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--permission-mode=bypassPermissions", "-p", "probe"),
        ("--disallowed-tools", "Bash", "--", "--restricted", "-p", "probe"),
        ("--tools", "Read,Edit", "--disallowed-tools", "Read", "--", "-p", "probe"),
    ):
        requests.clear()
        res = invoke(*harnctl, "cli", "launch", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (
            bad,
            res.returncode,
            res.stderr,
            requests,
        )

    print("cli.tools and cli.tools.deny positive, composable, runtime, passthrough and negative checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), ReadProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
