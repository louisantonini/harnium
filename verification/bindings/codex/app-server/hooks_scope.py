"""Verify Codex user-scope SessionStart/UserPromptSubmit hook scope, trust, restarts, symlinks, and all 7 hook bindings."""

MEMBERS = ["hooks.session_start.inject_context", "hooks.user_prompt_submit.inject_context"]

import json
import os
from pathlib import Path
import secrets
import shlex
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True

from verification.fixtures.codex.codex_hook_fixture import (
    hook_notifications,
    isolated_env,
    loopback_responses_server,
    make_context_hook_script,
    read_jsonl,
    run_cli,
    run_stdio_turn,
    snapshot_tree,
    stdio_app_server,
    unix_daemon,
    write_local_config,
)
from verification.fixtures.codex.daemon_fixture import LocalDaemonWs

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
EXPECTED_VERSION = f"codex-cli {REVISION}"

ALL_SEVEN_HOOK_BINDINGS = (
    ("session-start", "hooks.session_start.inject_context", True),
    ("user-prompt-submit", "hooks.user_prompt_submit.inject_context", False),
    ("pre-tool-use", "hooks.pre_tool_use.veto", True),
    ("session-end", "hooks.session_end.observe", True),
    ("pre-compact", "hooks.pre_compact.veto", True),
    ("subagent-start", "hooks.subagent_start.observe", True),
    ("subagent-stop", "hooks.subagent_stop.observe", True),
)


def _check_all_seven_help_and_discovery(binary, env, cwd):
    caps_res = run_cli(binary, ["codex", "bindings"], env=env, cwd=cwd)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]

    for subcmd, binding_id, supports_matcher in ALL_SEVEN_HOOK_BINDINGS:
        help_res = run_cli(
            binary,
            ["codex", "--trace", "app-server", "hooks", subcmd, "--help"],
            env=env,
            cwd=cwd,
        )
        assert help_res.returncode == 0, (subcmd, help_res.stderr)
        assert not help_res.stderr, (subcmd, help_res.stderr)
        assert f"Usage: harnctl codex app-server hooks {subcmd}" in help_res.stdout, (subcmd, help_res.stdout)
        for opt in ("--codex-home <DIR>", "--command <CMD>", "--timeout <SECONDS>", "--project <DIR>", "--expected-version <VERSION>", "--trust"):
            assert opt in help_res.stdout, (subcmd, opt, help_res.stdout)
        if supports_matcher:
            assert "--matcher <REGEX>" in help_res.stdout, (subcmd, help_res.stdout)
        else:
            assert "--matcher" not in help_res.stdout, (subcmd, help_res.stdout)
        normalized_help = " ".join(help_res.stdout.split())
        assert "<CODEX_HOME>/config.toml" in normalized_help and "user-wide" in normalized_help, (subcmd, help_res.stdout)
        assert "applies to all projects sharing this CODEX_HOME" in normalized_help, (subcmd, help_res.stdout)
        assert "does NOT scope the hook to this project" in normalized_help, (subcmd, help_res.stdout)
        assert "without --trust, hook is registered untrusted" in normalized_help, (subcmd, help_res.stdout)

        cmd_path = f"app-server hooks {subcmd}"
        assert caps["commands"][cmd_path] == binding_id, (subcmd, caps["commands"])
        entry = caps["interfaces"]["app-server"][binding_id]
        assert entry["implemented"] is True, entry
        assert entry["available"] is True, entry
        assert entry["native_member"] is None, entry
        assert entry["command"] == cmd_path, entry
        assert "<CODEX_HOME>/config.toml" in entry["usage"] and "user-wide" in entry["usage"], entry
        assert "--project" in entry["usage"] and "--trust" in entry["usage"], entry
        inputs_by_name = {item["name"]: item for item in entry["contract"]["inputs"]}
        expected_inputs = {"codex-home", "command", "timeout", "project", "expected-version", "trust"}
        if supports_matcher:
            expected_inputs.add("matcher")
        assert set(inputs_by_name) == expected_inputs, (subcmd, inputs_by_name)
        assert entry["contract"]["effect"] == "edit", entry
        assert entry["implementation"]["mechanism"] == "stdio", entry


def _run_daemon_turn_via_harnctl(binary, sock_path, server, env, cwd, prompt):
    ws = LocalDaemonWs(sock_path)
    try:
        tid = ws.call(
            "thread/start",
            {
                "model": "mock-model",
                "modelProvider": "mock_provider",
                "cwd": str(cwd),
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )["thread"]["id"]
        with server.lock:
            before = len(server.requests)
        res = run_cli(
            binary,
            ["codex", "app-server", "turn", "start", "--socket", str(sock_path), "--thread", tid, "--", prompt],
            env=env,
            cwd=cwd,
        )
        assert res.returncode == 0, res.stderr
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            state = ws.call("thread/read", {"threadId": tid, "includeTurns": False})
            if state["thread"]["status"]["type"] == "idle":
                with server.lock:
                    reqs = list(server.requests[before:])
                if reqs:
                    return reqs
            time.sleep(0.05)
        raise AssertionError(f"daemon turn timed out for {prompt!r}")
    finally:
        ws.close()


def check_user_scope_hooks(binary, trace_path, root, server):
    home = root / "home"
    tmpdir = root / "tmp"
    codex_home_1 = root / "codex_home_1"
    codex_home_2 = root / "codex_home_2"
    sym_home = root / "sym_home"
    disabled_home = root / "disabled_home"
    proj_a = root / "proj_a"
    proj_b = root / "proj_b"
    for path in (home, tmpdir, codex_home_1, codex_home_2, sym_home, disabled_home, proj_a, proj_b):
        path.mkdir(mode=0o700)

    env_1 = isolated_env(home, tmpdir, codex_home_1)
    env_2 = isolated_env(home, tmpdir, codex_home_2)

    version = subprocess.run(
        ["codex", "--version"],
        cwd=proj_a,
        env=env_1,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    ).stdout.strip()
    assert version == EXPECTED_VERSION, f"Expected {EXPECTED_VERSION}, got {version!r}"

    trace_file = trace_path if trace_path is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    trace_flag = f"--trace={trace_file}"

    # 1. Assess all 7 existing registration help/discovery contracts.
    _check_all_seven_help_and_discovery(binary, env_1, proj_a)

    preexisting_ss = json.dumps(f"{sys.executable} -c 'pass'")
    preexisting_ups = json.dumps(f"{sys.executable} -c 'print(1)'")
    extra_toml = f"""
[history]
persistence = "save-all"

[[hooks.SessionStart]]
matcher = "^resume$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {preexisting_ss}
timeout = 5

[[hooks.UserPromptSubmit]]

[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = {preexisting_ups}
timeout = 5
"""
    cfg_1 = write_local_config(
        codex_home_1,
        server.server_port,
        trusted_projects=(proj_a, proj_b),
        extra_toml=extra_toml,
    )
    baseline_cfg_1 = cfg_1.read_text(encoding="utf-8")
    cfg_2 = write_local_config(codex_home_2, server.server_port, trusted_projects=(proj_a, proj_b))
    baseline_cfg_2 = cfg_2.read_bytes()

    (disabled_home / "config.toml").write_text("[features]\nhooks = false\n", encoding="utf-8")

    # 2. Assess unsafe / invalid path and argument rejection before modifying config.
    regular_file = root / "regular.txt"
    regular_file.write_text("x", encoding="utf-8")
    bad_cases = [
        ["codex", "app-server", "hooks", "session-start", "--command", "echo ok", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(root / "missing"), "--command", "echo ok", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(regular_file), "--command", "echo ok", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home_1), "--command", "echo ok", "--project", str(root / "missing_proj")],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home_1), "--command", "echo ok", "--project", str(regular_file)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", f"{codex_home_1}\n", "--command", "echo ok", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "user-prompt-submit", "--codex-home", str(codex_home_1), "--command", "echo ok", "--project", f"{proj_a}\r"],
        ["codex", "app-server", "hooks", "user-prompt-submit", "--codex-home", str(codex_home_1), "--command", "echo\nok", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "user-prompt-submit", "--codex-home", str(codex_home_1), "--command", "echo ok", "--matcher", "^a$", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home_1), "--command", "echo ok", "--expected-version", "bad\nver", "--project", str(proj_a)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(disabled_home), "--command", "echo ok", "--project", str(proj_a)],
    ]
    for bad in bad_cases:
        res = run_cli(binary, bad, env=env_1, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
    assert cfg_1.read_text(encoding="utf-8") == baseline_cfg_1
    assert (disabled_home / "config.toml").read_text(encoding="utf-8") == "[features]\nhooks = false\n"

    # 3. Assess symlinked --codex-home and --project canonicalization in isolated sym_home.
    write_local_config(sym_home, server.server_port, trusted_projects=(proj_a,))
    sym_ch_link = root / "sym_ch_link"
    sym_proj_link = root / "sym_proj_link"
    sym_ch_link.symlink_to(sym_home)
    sym_proj_link.symlink_to(proj_a)
    sym_res = run_cli(
        binary,
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(sym_ch_link),
            "--project", str(sym_proj_link),
            "--command", f"{sys.executable} -c 'pass'",
        ],
        env=isolated_env(home, tmpdir, sym_home),
        cwd=proj_a,
    )
    assert sym_res.returncode == 0, sym_res.stderr
    sym_payload = json.loads(sym_res.stdout)["result"]
    assert Path(sym_payload["sourcePath"]).resolve() == (sym_home / "config.toml").resolve(), sym_payload
    assert sym_payload["trustStatus"] == "untrusted", sym_payload
    assert not (proj_a / ".codex").exists()

    # 4. Snapshot proj_a and proj_b before registering user-scope hooks on codex_home_1.
    proj_a_before = snapshot_tree(proj_a)
    proj_b_before = snapshot_tree(proj_b)

    ss_marker = f"USER_SS_{secrets.token_hex(6)}"
    ups_marker = f"USER_UPS_{secrets.token_hex(6)}"
    untrusted_marker = f"USER_UNTRUSTED_{secrets.token_hex(6)}"

    ss_log = root / "user_ss.jsonl"
    ups_log = root / "user_ups.jsonl"
    untrusted_log = root / "user_untrusted.jsonl"

    ss_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "ss_hook.py", ss_log, "SessionStart", ss_marker)),
    ])
    ups_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "ups_hook.py", ups_log, "UserPromptSubmit", ups_marker)),
    ])
    untrusted_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "untrusted_hook.py", untrusted_log, "UserPromptSubmit", untrusted_marker)),
    ])

    # Default registration without --trust must stay untrusted and not create project files.
    untrusted_reg = run_cli(
        binary,
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", untrusted_cmd,
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert untrusted_reg.returncode == 0, untrusted_reg.stderr
    untrusted_res = json.loads(untrusted_reg.stdout)["result"]
    assert untrusted_res["trustStatus"] == "untrusted", untrusted_res
    assert untrusted_res["enabled"] is True, untrusted_res
    assert Path(untrusted_res["sourcePath"]).resolve() == cfg_1.resolve(), untrusted_res

    # Trusted SessionStart + UserPromptSubmit registrations with --trace receipts.
    ss_reg = run_cli(
        binary,
        [
            "codex", trace_flag, "app-server", "hooks", "session-start",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", ss_cmd,
            "--matcher", "^startup$",
            "--timeout", "10",
            "--expected-version", untrusted_res["configVersion"],
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert ss_reg.returncode == 0, ss_reg.stderr
    ss_payload = json.loads(ss_reg.stdout)
    assert ss_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server",
        "binding": "hooks.session_start.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ss_payload
    ss_res = ss_payload["result"]
    assert ss_res["trustStatus"] == "trusted" and ss_res["enabled"] is True
    assert Path(ss_res["sourcePath"]).resolve() == cfg_1.resolve()

    ups_reg = run_cli(
        binary,
        [
            "codex", trace_flag, "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", ups_cmd,
            "--timeout", "10",
            "--expected-version", ss_res["configVersion"],
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert ups_reg.returncode == 0, ups_reg.stderr
    ups_payload = json.loads(ups_reg.stdout)
    assert ups_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server",
        "binding": "hooks.user_prompt_submit.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ups_payload
    ups_res = ups_payload["result"]
    assert ups_res["trustStatus"] == "trusted" and ups_res["enabled"] is True
    assert Path(ups_res["sourcePath"]).resolve() == cfg_1.resolve()

    # Verify config preservation and zero project-local writes.
    cfg_1_text = cfg_1.read_text(encoding="utf-8")
    assert 'persistence = "save-all"' in cfg_1_text, cfg_1_text
    assert "^resume$" in cfg_1_text, cfg_1_text
    assert "print(1)" in cfg_1_text, cfg_1_text
    assert snapshot_tree(proj_a) == proj_a_before, "Unexpected files written under proj_a"
    assert snapshot_tree(proj_b) == proj_b_before, "Unexpected files written under proj_b"

    # 5. Stdio app-server delivery on proj_a and peer proj_b, before and after restart.
    for restart_label in ("stdio-initial", "stdio-restarted"):
        with stdio_app_server(proj_a, env_1, client_name=f"scope-{restart_label}") as client:
            for proj in (proj_a, proj_b):
                tid, _, evs1, reqs1 = run_stdio_turn(client, server, proj, f"{restart_label}-{proj.name}-1")
                assert len(hook_notifications(evs1, "hook/completed", "sessionStart")) == 1, evs1
                assert len(hook_notifications(evs1, "hook/completed", "userPromptSubmit")) == 1, evs1
                blob1 = json.dumps(reqs1[0]["input"])
                assert ss_marker in blob1 and ups_marker in blob1, blob1
                assert untrusted_marker not in blob1, blob1

                _, _, evs2, reqs2 = run_stdio_turn(client, server, proj, f"{restart_label}-{proj.name}-2", thread_id=tid)
                assert not hook_notifications(evs2, "hook/completed", "sessionStart"), evs2
                blob2 = json.dumps(reqs2[0]["input"])
                assert ups_marker in blob2 and untrusted_marker not in blob2, blob2

    # 6. Unix daemon delivery on proj_a and peer proj_b across daemon restart.
    for idx in (1, 2):
        sock = root / f"scope_daemon_{idx}.sock"
        with unix_daemon(sock, proj_a, env_1):
            for proj in (proj_a, proj_b):
                reqs = _run_daemon_turn_via_harnctl(binary, sock, server, env_1, proj, f"daemon-{idx}-{proj.name}")
                blob = json.dumps(reqs[0]["input"])
                assert ss_marker in blob and ups_marker in blob, blob
                assert untrusted_marker not in blob, blob

    # 7. Distinct CODEX_HOME negative control (codex_home_2 must NOT deliver codex_home_1's hooks).
    with stdio_app_server(proj_a, env_2, client_name="scope-distinct-home") as client_2:
        _, _, evs_h2, reqs_h2 = run_stdio_turn(client_2, server, proj_a, "distinct-home-neg")
        assert not hook_notifications(evs_h2, "hook/started", "sessionStart"), evs_h2
        assert not hook_notifications(evs_h2, "hook/started", "userPromptSubmit"), evs_h2
        blob_h2 = json.dumps(reqs_h2[0]["input"])
        assert ss_marker not in blob_h2 and ups_marker not in blob_h2, blob_h2
    assert cfg_2.read_bytes() == baseline_cfg_2

    # 8. Removing registered hooks from codex_home_1/config.toml stops delivery across fresh restart.
    cfg_1.write_text(baseline_cfg_1, encoding="utf-8")
    with stdio_app_server(proj_a, env_1, client_name="scope-after-removal") as client_removed:
        for proj in (proj_a, proj_b):
            _, _, evs_rem, reqs_rem = run_stdio_turn(client_removed, server, proj, f"after-removal-{proj.name}")
            assert not hook_notifications(evs_rem, "hook/started", "sessionStart"), evs_rem
            assert not hook_notifications(evs_rem, "hook/started", "userPromptSubmit"), evs_rem
            blob_rem = json.dumps(reqs_rem[0]["input"])
            assert ss_marker not in blob_rem and ups_marker not in blob_rem, blob_rem

    assert read_jsonl(untrusted_log) == [], "Untrusted hook executed!"
    assert len(read_jsonl(ss_log)) == 8, read_jsonl(ss_log)
    assert len(read_jsonl(ups_log)) == 12, read_jsonl(ups_log)
    assert not server.unexpected, f"Unexpected HTTP requests: {server.unexpected}"

    trace_records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert ss_payload["meta"] in trace_records, trace_records
    assert ups_payload["meta"] in trace_records, trace_records


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="hcx-scope-") as tmp, loopback_responses_server() as server:
        check_user_scope_hooks(binary, trace_arg, Path(tmp).resolve(), server)
    print(
        f"{EXPECTED_VERSION} verified user-scope hook registration, explicit trust, restarts, "
        "cross-home isolation, symlink handling, and all 7 hook registration help/discovery contracts."
    )
