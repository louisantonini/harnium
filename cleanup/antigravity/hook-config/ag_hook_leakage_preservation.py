"""Verify workspace hook scoping (no cross-project leakage), preservation, and clean teardown on loopback ACP."""
MEMBERS = [
    "hooks.PostInvocation",
    "hooks.PostToolUse",
    "hooks.PreInvocation",
    "hooks.PreToolUse",
    "hooks.SessionStart",
    "hooks.Stop",
    "hooks.register.config",
]

import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent / "shared"))
from filesystem_fixture import snapshot
from loopback import init_dummy_auth, isolated_env, start_server


def run_json(cmd, *, env, cwd, timeout=30):
    res = subprocess.run(cmd, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                         capture_output=True, text=True, timeout=timeout)
    assert res.returncode == 0, (cmd, res.stderr, res.stdout)
    return json.loads(res.stdout)["result"]


def read_jsonl(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp_dir = root / "home", root / "tmp"
    proj_hooked, proj_sibling = root / "proj_hooked", root / "proj_sibling"
    for d in (home, tmp_dir, proj_hooked, proj_sibling):
        d.mkdir()

    (proj_hooked / "target.txt").write_text("hooked-file\n")
    (proj_sibling / "target.txt").write_text("sibling-file\n")
    keep_skill = proj_hooked / ".agents" / "skills" / "keep" / "SKILL.md"
    keep_skill.parent.mkdir(parents=True)
    keep_skill.write_text("---\nname: keep\ndescription: Preserve skill.\n---\n")

    hooked_log = root / "hooked_events.jsonl"
    sibling_log = root / "sibling_events.jsonl"

    def make_logger(script_path, log_path):
        script_path.write_text(
            f"""#!/usr/bin/env python3
import json, pathlib, sys
event = json.load(sys.stdin)
with pathlib.Path({json.dumps(str(log_path))}).open("a") as f:
    f.write(json.dumps(event) + "\\n")
print("{{}}")
"""
        )
        script_path.chmod(0o700)

    hooked_script = root / "hooked_handler.py"
    sibling_script = root / "sibling_handler.py"
    make_logger(hooked_script, hooked_log)
    make_logger(sibling_script, sibling_log)

    sibling_hooks = proj_sibling / ".agents" / "hooks.json"
    sibling_hooks.parent.mkdir(parents=True)
    sibling_hooks.write_text(json.dumps({
        "sibling-keep": {"PreInvocation": [{"type": "command", "command": str(sibling_script)}]}
    }))

    def choose_tool(body):
        text = json.dumps(body.get("contents", []))
        target = proj_hooked / "target.txt" if "HOOKED_TURN" in text else proj_sibling / "target.txt"
        return "read_file", {"Path": str(target)}

    srv = start_server(tool_call=choose_tool)
    try:
        env = isolated_env(home, tmp_dir, f"http://127.0.0.1:{srv.server_port}")
        init_dummy_auth(env, home)
        before_sibling = snapshot(proj_sibling)
        before_keep = keep_skill.read_bytes()

        # Baseline turn on sibling project before creating hooked project's hooks.json.
        baseline = run_json([*setup_cli, "acp", "turn", "start", "--project", proj_sibling, "--text", "SIBLING_TURN"],
                            env=env, cwd=root)
        baseline_sid = baseline["session_id"]
        assert not read_jsonl(hooked_log)
        sib_events_0 = read_jsonl(sibling_log)
        assert [e["hookEventName"] for e in sib_events_0] == ["PreInvocation", "PreInvocation"]
        assert all(e["conversationId"] == baseline_sid for e in sib_events_0)

        # Register all 6 hooks on proj_hooked using traced cli.
        reg = run_json([
            *cli, "hook-config", "create", "--project", proj_hooked, "--matcher", "read_file",
            "--session-start", hooked_script, "--pre-tool-use", hooked_script,
            "--post-tool-use", hooked_script, "--pre-invocation", hooked_script,
            "--post-invocation", hooked_script, "--stop", hooked_script,
        ], env=env, cwd=root)
        hooks_file = proj_hooked / ".agents" / "hooks.json"
        assert Path(reg["path"]) == hooks_file and hooks_file.is_file()
        assert keep_skill.read_bytes() == before_keep
        assert snapshot(proj_sibling) == before_sibling
        before_hooked = snapshot(proj_hooked)

        # Real ACP turn in proj_hooked triggers all 6 lifecycle events without touching sibling.
        hooked_turn = run_json(
            [*setup_cli, "acp", "turn", "start", "--project", proj_hooked, "--text", "HOOKED_TURN"],
            env=env, cwd=root,
        )
        hooked_sid = hooked_turn["session_id"]
        hooked_events = read_jsonl(hooked_log)
        names = [e["hookEventName"] for e in hooked_events]
        assert {"SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "PostInvocation", "Stop"} <= set(names), names
        assert all(e["conversationId"] == hooked_sid for e in hooked_events)
        assert any(e["hookEventName"] == "PreToolUse" and e["toolCall"]["name"] == "read_file" for e in hooked_events)
        assert any(e["hookEventName"] == "PostToolUse" and e["toolCall"]["name"] == "read_file" for e in hooked_events)
        assert hooked_events[-1]["hookEventName"] == "Stop" and hooked_events[-1]["fullyIdle"] is True
        assert len(read_jsonl(sibling_log)) == len(sib_events_0), "proj_hooked turn leaked to sibling hook"
        assert snapshot(proj_hooked) == before_hooked
        assert snapshot(proj_sibling) == before_sibling

        # Subsequent ACP turn in proj_sibling must not trigger proj_hooked hooks and preserves sibling hooks.
        sib_turn = run_json(
            [*setup_cli, "acp", "turn", "start", "--project", proj_sibling, "--text", "SIBLING_TURN"],
            env=env, cwd=root,
        )
        assert len(read_jsonl(hooked_log)) == len(hooked_events), "proj_hooked hook leaked to sibling project"
        sib_events_1 = read_jsonl(sibling_log)
        assert len(sib_events_1) == len(sib_events_0) + 2
        assert all(e["conversationId"] == sib_turn["session_id"] for e in sib_events_1[len(sib_events_0):])
        assert snapshot(proj_hooked) == before_hooked
        assert snapshot(proj_sibling) == before_sibling

        # Removing hooks.json stops all proj_hooked hook invocations on fresh turns (no cached state leakage).
        hooks_file.unlink()
        after_remove = run_json(
            [*setup_cli, "acp", "turn", "start", "--project", proj_hooked, "--text", "HOOKED_TURN"],
            env=env, cwd=root,
        )
        assert after_remove["session_id"] != hooked_sid
        assert len(read_jsonl(hooked_log)) == len(hooked_events), "hooks continued firing after hooks.json removal"
        assert not list(tmp_dir.glob("harnctl-*"))
    finally:
        srv.shutdown()
