"""Verify native InstructionsLoaded hook observation, source/scope attribution, and context distinction."""

EVENTS = ['hook.InstructionsLoaded']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import observe_hook, Messages, requests, harnctl

READ_TARGET = None
EVENTS_DIR = None
EXPECTED_EVENTS = 0


def wait_for_events(expected, timeout=6.0):
    if EVENTS_DIR is None:
        return
    if expected == 0:
        time.sleep(0.3)
        return
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if len(list(EVENTS_DIR.glob("*.json"))) >= expected:
            return
        time.sleep(0.05)


class InstructionsProbe(Messages):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        conversation = json.dumps(body.get("messages", []))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(
            id=f"msg_{len(requests)}", type="message", role="assistant",
            model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))

        if "read-nested-probe" in conversation and "tool_result" not in conversation:
            assert READ_TARGET is not None
            event("content_block_start", index=0, content_block=dict(
                type="tool_use", id="toolu_read", name="Read", input={}))
            event("content_block_delta", index=0, delta=dict(
                type="input_json_delta", partial_json=json.dumps({"file_path": str(READ_TARGET)})))
            stop_reason = "tool_use"
        else:
            # InstructionsLoaded runs asynchronously. Wait
            # for expected concurrent hook processes to flush before print mode exits.
            wait_for_events(EXPECTED_EVENTS)
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text="instructions-probe-done"))
            stop_reason = "end_turn"

        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason=stop_reason, stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def check_rejected_inputs(root, proj, env):
    non_exec = root / "non-exec-instructions-hook"
    non_exec.write_text("#!/bin/sh\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "InstructionsLoaded", non_exec,
         "--", "-p", "--", "rejected-probe"],
        env=env, cwd=proj, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = root / "exec-instructions-hook"
    exec_hook.write_text("#!/bin/sh\n")
    exec_hook.chmod(0o700)
    conflict_native = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "InstructionsLoaded", exec_hook,
         "--", "--settings={}", "-p", "--", "rejected-probe"],
        env=env, cwd=proj, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert conflict_native.returncode != 0 and not requests, (
        conflict_native.returncode, conflict_native.stderr, requests)

    settings_file = root / "extra-settings.json"
    settings_file.write_text("{}\n")
    conflict_flag = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "InstructionsLoaded", exec_hook,
         "--settings", settings_file, "--", "-p", "--", "rejected-probe"],
        env=env, cwd=proj, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert conflict_flag.returncode != 0 and not requests, (
        conflict_flag.returncode, conflict_flag.stderr, requests)
    print("InstructionsLoaded launch validation rejected non-executable handlers and --settings conflicts.")


def write_hook(root, events_dir):
    hook = root / "on-instructions-loaded"
    dir_str = str(events_dir).replace("'", "'\\''")
    hook.write_text(f"""#!/bin/sh
set -eu
tmp="$(mktemp '{dir_str}/ev.XXXXXX')"
cat > "$tmp"
mv "$tmp" "$tmp.json"
printf '%s\\n' '{{"hookSpecificOutput":{{"hookEventName":"InstructionsLoaded","additionalContext":"HOOK_ADDITIONAL_CONTEXT_MARKER"}}}}'
""")
    hook.chmod(0o700)
    return hook


def clear_events(events_dir):
    for p in events_dir.iterdir():
        p.unlink()


def load_events(events_dir, proj):
    events = []
    for p in sorted(events_dir.glob("*.json")):
        ev = json.loads(p.read_text())
        observe_hook(ev)
        assert ev["hook_event_name"] == "InstructionsLoaded", ev
        assert Path(ev["cwd"]).resolve() == proj, ev
        assert ev.get("session_id"), ev
        assert ev.get("file_path"), ev
        assert ev.get("memory_type"), ev
        assert ev.get("load_reason"), ev
        events.append(ev)
    return events


def markers_in(blob, markers):
    return {m for m in markers if m in blob}


def check_full_lifecycle(proj, files, hook, events_dir, env):
    global EXPECTED_EVENTS
    requests.clear()
    clear_events(events_dir)
    EXPECTED_EVENTS = 7

    result = subprocess.run(
        [*harnctl, "cli", "launch",
         "--on", "InstructionsLoaded", hook,
         "--append-system-prompt", "APPENDED_PROMPT_MARKER",
         "--", "-p", "--tools", "Read", "--allowedTools", "Read",
         "--", "read-nested-probe"],
        env=env, cwd=proj, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert result.returncode == 0 and "instructions-probe-done" in result.stdout, (
        result.returncode, result.stderr, result.stdout)

    events = load_events(events_dir, proj)
    by_path = {Path(ev["file_path"]).resolve(): ev for ev in events}
    assert len(events) == len(by_path), events
    session_ids = {ev["session_id"] for ev in events}
    assert len(session_ids) == 1, session_ids

    expected_paths = {
        files["user"],
        files["project"],
        files["included"],
        files["local"],
        files["always_rule"],
        files["nested"],
        files["scoped_rule"],
    }
    assert set(by_path.keys()) == expected_paths, (sorted(map(str, by_path)), sorted(map(str, expected_paths)))
    assert files["unmatched_rule"] not in by_path

    # Startup sources
    user_ev = by_path[files["user"]]
    assert user_ev["memory_type"] == "User" and user_ev["load_reason"] == "session_start", user_ev
    assert "trigger_file_path" not in user_ev and "parent_file_path" not in user_ev, user_ev

    proj_ev = by_path[files["project"]]
    assert proj_ev["memory_type"] == "Project" and proj_ev["load_reason"] == "session_start", proj_ev

    local_ev = by_path[files["local"]]
    assert local_ev["memory_type"] == "Local" and local_ev["load_reason"] == "session_start", local_ev

    always_ev = by_path[files["always_rule"]]
    assert always_ev["memory_type"] == "Project" and always_ev["load_reason"] == "session_start", always_ev

    # @include attribution
    inc_ev = by_path[files["included"]]
    assert inc_ev["memory_type"] == "Project" and inc_ev["load_reason"] == "include", inc_ev
    assert Path(inc_ev["parent_file_path"]).resolve() == files["project"], inc_ev

    # Lazy nested traversal and path-scoped rule triggered by Read
    nested_ev = by_path[files["nested"]]
    assert nested_ev["memory_type"] == "Project" and nested_ev["load_reason"] == "nested_traversal", nested_ev
    assert Path(nested_ev["trigger_file_path"]).resolve() == files["sub_target"], nested_ev

    scoped_ev = by_path[files["scoped_rule"]]
    assert scoped_ev["memory_type"] == "Project" and scoped_ev["load_reason"] == "path_glob_match", scoped_ev
    assert Path(scoped_ev["trigger_file_path"]).resolve() == files["sub_target"], scoped_ev
    assert isinstance(scoped_ev.get("globs"), list) and scoped_ev["globs"], scoped_ev

    # Context distinction in model input across turn 1 (before Read) and turn 2 (after Read)
    assert len(requests) == 2, len(requests)
    all_markers = (
        "USER_INSTRUCTION_MARKER",
        "PROJECT_INSTRUCTION_MARKER",
        "INCLUDED_INSTRUCTION_MARKER",
        "LOCAL_INSTRUCTION_MARKER",
        "ALWAYS_RULE_MARKER",
        "SCOPED_RULE_MARKER",
        "NESTED_CLAUDE_MARKER",
        "UNMATCHED_RULE_MARKER",
        "APPENDED_PROMPT_MARKER",
        "HOOK_ADDITIONAL_CONTEXT_MARKER",
    )

    req0_sys = markers_in(json.dumps(requests[0].get("system", "")), all_markers)
    req0_msg = markers_in(json.dumps(requests[0].get("messages", [])), all_markers)
    assert req0_sys == {"APPENDED_PROMPT_MARKER"}, req0_sys
    assert req0_msg == {
        "USER_INSTRUCTION_MARKER",
        "PROJECT_INSTRUCTION_MARKER",
        "INCLUDED_INSTRUCTION_MARKER",
        "LOCAL_INSTRUCTION_MARKER",
        "ALWAYS_RULE_MARKER",
    }, req0_msg

    req1_sys = markers_in(json.dumps(requests[1].get("system", "")), all_markers)
    req1_msg = markers_in(json.dumps(requests[1].get("messages", [])), all_markers)
    assert req1_sys == {"APPENDED_PROMPT_MARKER"}, req1_sys
    assert req1_msg == {
        "USER_INSTRUCTION_MARKER",
        "PROJECT_INSTRUCTION_MARKER",
        "INCLUDED_INSTRUCTION_MARKER",
        "LOCAL_INSTRUCTION_MARKER",
        "ALWAYS_RULE_MARKER",
        "SCOPED_RULE_MARKER",
        "NESTED_CLAUDE_MARKER",
    }, req1_msg
    print("InstructionsLoaded observed User, Project, Local, include, nested and path-scoped loads with context distinction.")


def check_setting_sources_scoping(proj, files, hook, events_dir, env):
    global EXPECTED_EVENTS
    all_markers = (
        "USER_INSTRUCTION_MARKER",
        "PROJECT_INSTRUCTION_MARKER",
        "INCLUDED_INSTRUCTION_MARKER",
        "LOCAL_INSTRUCTION_MARKER",
        "ALWAYS_RULE_MARKER",
        "SCOPED_RULE_MARKER",
        "NESTED_CLAUDE_MARKER",
        "UNMATCHED_RULE_MARKER",
        "APPENDED_PROMPT_MARKER",
        "HOOK_ADDITIONAL_CONTEXT_MARKER",
    )

    # Project-only setting sources: excludes User and Local instruction files.
    requests.clear()
    clear_events(events_dir)
    EXPECTED_EVENTS = 3
    proj_only = subprocess.run(
        [*harnctl, "cli", "launch",
         "--setting-sources", "project",
         "--on", "InstructionsLoaded", hook,
         "--append-system-prompt", "APPENDED_PROMPT_MARKER",
         "--", "-p", "--", "project-only-probe"],
        env=env, cwd=proj, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert proj_only.returncode == 0 and "instructions-probe-done" in proj_only.stdout, (
        proj_only.returncode, proj_only.stderr, proj_only.stdout)
    proj_events = load_events(events_dir, proj)
    proj_paths = {Path(ev["file_path"]).resolve() for ev in proj_events}
    assert proj_paths == {files["project"], files["included"], files["always_rule"]}, (
        sorted(map(str, proj_paths)))
    assert all(ev["memory_type"] == "Project" for ev in proj_events), proj_events
    assert len(requests) == 1, len(requests)
    assert markers_in(json.dumps(requests[0].get("system", "")), all_markers) == {"APPENDED_PROMPT_MARKER"}
    assert markers_in(json.dumps(requests[0].get("messages", [])), all_markers) == {
        "PROJECT_INSTRUCTION_MARKER",
        "INCLUDED_INSTRUCTION_MARKER",
        "ALWAYS_RULE_MARKER",
    }

    # Empty setting sources: zero instruction files loaded, system prompt append still active.
    requests.clear()
    clear_events(events_dir)
    EXPECTED_EVENTS = 0
    no_sources = subprocess.run(
        [*harnctl, "cli", "launch",
         "--setting-sources", "",
         "--on", "InstructionsLoaded", hook,
         "--append-system-prompt", "APPENDED_PROMPT_MARKER",
         "--", "-p", "--", "no-sources-probe"],
        env=env, cwd=proj, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert no_sources.returncode == 0 and "instructions-probe-done" in no_sources.stdout, (
        no_sources.returncode, no_sources.stderr, no_sources.stdout)
    assert load_events(events_dir, proj) == [], list(events_dir.iterdir())
    assert len(requests) == 1, len(requests)
    assert markers_in(json.dumps(requests[0].get("system", "")), all_markers) == {"APPENDED_PROMPT_MARKER"}
    assert markers_in(json.dumps(requests[0].get("messages", [])), all_markers) == set()
    print("InstructionsLoaded respected --setting-sources scoping independently of --append-system-prompt.")


def check(root, server):
    global READ_TARGET, EVENTS_DIR
    # Keep user HOME/.claude as a sibling of project so user memory is never traversed as ancestor project memory.
    home = root / "user-home"
    home.mkdir()
    config = home / ".claude"
    config.mkdir()
    proj = root / "project"
    proj.mkdir()

    user_md = config / "CLAUDE.md"
    user_md.write_text("USER_INSTRUCTION_MARKER\n")

    included_md = proj / "included.md"
    included_md.write_text("INCLUDED_INSTRUCTION_MARKER\n")

    project_md = proj / "CLAUDE.md"
    project_md.write_text("PROJECT_INSTRUCTION_MARKER\n@included.md\n")

    local_md = proj / "CLAUDE.local.md"
    local_md.write_text("LOCAL_INSTRUCTION_MARKER\n")

    rules_dir = proj / ".claude" / "rules"
    rules_dir.mkdir(parents=True)
    always_rule = rules_dir / "always.md"
    always_rule.write_text("ALWAYS_RULE_MARKER\n")

    scoped_rule = rules_dir / "scoped.md"
    scoped_rule.write_text('---\npaths:\n  - "sub/**"\n---\nSCOPED_RULE_MARKER\n')

    unmatched_rule = rules_dir / "unmatched.md"
    unmatched_rule.write_text('---\npaths:\n  - "never/**"\n---\nUNMATCHED_RULE_MARKER\n')

    sub_dir = proj / "sub"
    sub_dir.mkdir()
    nested_md = sub_dir / "CLAUDE.md"
    nested_md.write_text("NESTED_CLAUDE_MARKER\n")

    sub_target = sub_dir / "hello.txt"
    sub_target.write_text("hello from sub\n")
    READ_TARGET = sub_target.resolve()

    files = dict(
        user=user_md.resolve(),
        project=project_md.resolve(),
        included=included_md.resolve(),
        local=local_md.resolve(),
        always_rule=always_rule.resolve(),
        scoped_rule=scoped_rule.resolve(),
        unmatched_rule=unmatched_rule.resolve(),
        nested=nested_md.resolve(),
        sub_target=sub_target.resolve(),
    )

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(root),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        projects={str(proj): dict(hasTrustDialogAccepted=True)},
    )))

    check_rejected_inputs(root, proj, env)
    events_dir = root / "events"
    events_dir.mkdir()
    EVENTS_DIR = events_dir
    hook = write_hook(root, events_dir)
    check_full_lifecycle(proj, files, hook, events_dir, env)
    check_setting_sources_scoping(proj, files, hook, events_dir, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), InstructionsProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
