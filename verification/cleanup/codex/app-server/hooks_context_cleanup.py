"""Cleanup verification for Codex SessionStart and UserPromptSubmit user-scope hook registrations."""

MEMBERS = [
    "hooks.session_start.inject_context",
    "hooks.user_prompt_submit.inject_context",
]

import json
from pathlib import Path
import secrets
import shlex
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


def _run_daemon_turn(sock_path, server, cwd, prompt):
    ws = LocalDaemonWs(sock_path)
    try:
        with server.lock:
            before = len(server.requests)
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
        ws.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": prompt}]})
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


def check_cleanup(binary, trace_path, root, server):
    home = root / "home"
    tmpdir = root / "tmp"
    codex_home_1 = root / "codex_home_1"
    codex_home_2 = root / "codex_home_2"
    disabled_home = root / "disabled_home"
    proj_a = root / "proj_a"
    proj_b = root / "proj_b"
    for path in (home, tmpdir, codex_home_1, codex_home_2, disabled_home, proj_a, proj_b):
        path.mkdir(mode=0o700)

    env_1 = isolated_env(home, tmpdir, codex_home_1)
    env_2 = isolated_env(home, tmpdir, codex_home_2)

    persist_ss_marker = f"PERSIST_CTX_SS_{secrets.token_hex(6)}"
    persist_ss_log = root / "persist_ctx_ss.jsonl"
    persist_ss_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "persist_ctx_ss.py", persist_ss_log, "SessionStart", persist_ss_marker)),
    ])
    untrusted_ups_marker = f"PERSIST_UNTRUSTED_UPS_{secrets.token_hex(6)}"
    untrusted_ups_log = root / "persist_untrusted_ups.jsonl"
    untrusted_ups_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "persist_untrusted_ups.py", untrusted_ups_log, "UserPromptSubmit", untrusted_ups_marker)),
    ])

    cfg_1 = write_local_config(
        codex_home_1,
        server.server_port,
        trusted_projects=(proj_a, proj_b),
        extra_toml=f"""[history]
persistence = "save-all"

[[hooks.UserPromptSubmit]]

[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = {json.dumps(untrusted_ups_cmd)}
timeout = 5
""",
    )
    seed_res = run_cli(
        binary,
        [
            "codex", "app-server", "hooks", "session-start",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", persist_ss_cmd,
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert seed_res.returncode == 0, seed_res.stderr
    baseline_cfg_1 = cfg_1.read_text(encoding="utf-8")
    cfg_2 = write_local_config(codex_home_2, server.server_port, trusted_projects=(proj_a, proj_b))
    baseline_cfg_2 = cfg_2.read_bytes()
    disabled_cfg = disabled_home / "config.toml"
    disabled_cfg.write_text("[features]\nhooks = false\n", encoding="utf-8")

    proj_a_before = snapshot_tree(proj_a)
    proj_b_before = snapshot_tree(proj_b)

    ss_marker = f"CLN_SS_{secrets.token_hex(6)}"
    ups_marker = f"CLN_UPS_{secrets.token_hex(6)}"
    ss_log = root / "cln_ss.jsonl"
    ups_log = root / "cln_ups.jsonl"
    ss_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "ss_hook.py", ss_log, "SessionStart", ss_marker)),
    ])
    ups_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "ups_hook.py", ups_log, "UserPromptSubmit", ups_marker)),
    ])

    trace_flag = f"--trace={trace_path}"

    # 1. Register SessionStart and UserPromptSubmit with exact trace receipts.
    ss_res = run_cli(
        binary,
        [
            "codex", trace_flag, "app-server", "hooks", "session-start",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", ss_cmd,
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert ss_res.returncode == 0, ss_res.stderr
    ss_payload = json.loads(ss_res.stdout)
    assert ss_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server",
        "binding": "hooks.session_start.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ss_payload

    ups_res = run_cli(
        binary,
        [
            "codex", trace_flag, "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", ups_cmd,
            "--expected-version", ss_payload["result"]["configVersion"],
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert ups_res.returncode == 0, ups_res.stderr
    ups_payload = json.loads(ups_res.stdout)
    assert ups_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server",
        "binding": "hooks.user_prompt_submit.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ups_payload

    # 2. Failed registrations must leave target configs byte-for-byte untouched.
    cfg_after_reg = cfg_1.read_bytes()
    for bad in (
        [
            "codex", "app-server", "hooks", "session-start",
            "--codex-home", str(codex_home_1), "--project", str(proj_a),
            "--command", "echo stale", "--expected-version", ss_payload["result"]["configVersion"],
        ],
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(disabled_home), "--project", str(proj_a),
            "--command", "echo disabled",
        ],
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(codex_home_1), "--project", str(proj_a),
            "--command", "   ",
        ],
    ):
        failed = run_cli(binary, bad, env=env_1, cwd=proj_a)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.stdout, failed.stderr)
    assert cfg_1.read_bytes() == cfg_after_reg
    assert disabled_cfg.read_text(encoding="utf-8") == "[features]\nhooks = false\n"

    # 3. Verify zero project-local writes and zero unexpected hook/config files in codex_home_1.
    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert cfg_2.read_bytes() == baseline_cfg_2
    assert not (codex_home_1 / "hooks.json").exists()
    assert [p for p in codex_home_1.iterdir() if p.suffix in (".toml", ".json")] == [cfg_1], list(codex_home_1.iterdir())
    assert 'persistence = "save-all"' in cfg_1.read_text(encoding="utf-8")

    # 4. Distinct home must not receive hooks (stdio or daemon); forced daemon exit must preserve intended persistence.
    with unix_daemon(root / "d1.sock", proj_a, env_1, force_exit=True):
        reqs_1 = _run_daemon_turn(root / "d1.sock", server, proj_a, "cln-daemon-force")
        blob_1 = json.dumps(reqs_1[0]["input"])
        assert ss_marker in blob_1 and ups_marker in blob_1, blob_1
        assert persist_ss_marker in blob_1 and untrusted_ups_marker not in blob_1, blob_1

    with stdio_app_server(proj_a, env_2, client_name="cln-home2") as client_2:
        _, _, evs_2, reqs_2 = run_stdio_turn(client_2, server, proj_a, "cln-home2")
        assert not hook_notifications(evs_2, "hook/started", "sessionStart")
        assert not hook_notifications(evs_2, "hook/started", "userPromptSubmit")
        blob_2 = json.dumps(reqs_2[0]["input"])
        assert ss_marker not in blob_2 and ups_marker not in blob_2, blob_2
        assert persist_ss_marker not in blob_2 and untrusted_ups_marker not in blob_2, blob_2
    with unix_daemon(root / "d_home2.sock", proj_a, env_2):
        reqs_d_h2 = _run_daemon_turn(root / "d_home2.sock", server, proj_a, "cln-home2-daemon")
        blob_d_h2 = json.dumps(reqs_d_h2[0]["input"])
        assert ss_marker not in blob_d_h2 and ups_marker not in blob_d_h2, blob_d_h2
        assert persist_ss_marker not in blob_d_h2 and untrusted_ups_marker not in blob_d_h2, blob_d_h2
    assert cfg_2.read_bytes() == baseline_cfg_2

    # 5. Restoring codex_home_1/config.toml removes registered hooks across stdio/daemon while preserving intended persistence.
    cfg_1.write_text(baseline_cfg_1, encoding="utf-8")
    with stdio_app_server(proj_a, env_1, client_name="cln-removed-stdio") as client_rem:
        for proj in (proj_a, proj_b):
            _, _, evs_rem, reqs_rem = run_stdio_turn(client_rem, server, proj, f"cln-rem-{proj.name}")
            assert len(hook_notifications(evs_rem, "hook/completed", "sessionStart")) == 1, evs_rem
            assert not hook_notifications(evs_rem, "hook/started", "userPromptSubmit")
            blob_rem = json.dumps(reqs_rem[0]["input"])
            assert ss_marker not in blob_rem and ups_marker not in blob_rem, blob_rem
            assert persist_ss_marker in blob_rem and untrusted_ups_marker not in blob_rem, blob_rem

    with unix_daemon(root / "d2.sock", proj_a, env_1):
        reqs_d2 = _run_daemon_turn(root / "d2.sock", server, proj_a, "cln-rem-daemon")
        blob_d2 = json.dumps(reqs_d2[0]["input"])
        assert ss_marker not in blob_d2 and ups_marker not in blob_d2, blob_d2
        assert persist_ss_marker in blob_d2 and untrusted_ups_marker not in blob_d2, blob_d2

    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert len(read_jsonl(ss_log)) == 1
    assert len(read_jsonl(ups_log)) == 1
    assert len(read_jsonl(persist_ss_log)) == 4, read_jsonl(persist_ss_log)
    assert read_jsonl(untrusted_ups_log) == [], "Preexisting untrusted hook executed!"
    assert not server.unexpected

    records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert ss_payload["meta"] in records, records
    assert ups_payload["meta"] in records, records


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="hcx-cln-ctx-") as tmp, loopback_responses_server() as server:
        check_cleanup(binary, trace_arg, Path(tmp).resolve(), server)
