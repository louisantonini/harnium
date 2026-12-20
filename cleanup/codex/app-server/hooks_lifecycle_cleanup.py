"""Cleanup verification for PreToolUse, SessionEnd, PreCompact, SubagentStart, and SubagentStop hooks."""

MEMBERS = [
    "hooks.pre_tool_use.veto",
    "hooks.session_end.observe",
    "hooks.pre_compact.veto",
    "hooks.subagent_start.observe",
    "hooks.subagent_stop.observe",
]

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True

from codex_hook_fixture import (
    isolated_env,
    loopback_responses_server,
    run_cli,
    run_stdio_turn,
    snapshot_tree,
    stdio_app_server,
    write_local_config,
)

HOOK_CASES = (
    ("pre-tool-use", "hooks.pre_tool_use.veto", "PreToolUse", "Bash"),
    ("session-end", "hooks.session_end.observe", "SessionEnd", "^other$"),
    ("pre-compact", "hooks.pre_compact.veto", "PreCompact", "^manual$"),
    ("subagent-start", "hooks.subagent_start.observe", "SubagentStart", "^worker$"),
    ("subagent-stop", "hooks.subagent_stop.observe", "SubagentStop", "^worker$"),
)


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

    preexisting_cmd = json.dumps(f"{sys.executable} -c 'pass'")
    cfg_1 = write_local_config(
        codex_home_1,
        server.server_port,
        trusted_projects=(proj_a, proj_b),
        extra_toml=f"""[history]
persistence = "save-all"

[[hooks.SessionStart]]
matcher = "^resume$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
""",
    )
    baseline_cfg_1 = cfg_1.read_text(encoding="utf-8")
    cfg_2 = write_local_config(codex_home_2, server.server_port, trusted_projects=(proj_a, proj_b))
    baseline_cfg_2 = cfg_2.read_bytes()
    disabled_cfg = disabled_home / "config.toml"
    disabled_cfg.write_text("[features]\nhooks = false\n", encoding="utf-8")

    proj_a_before = snapshot_tree(proj_a)
    proj_b_before = snapshot_tree(proj_b)

    marker_log = root / "lifecycle_hooks.jsonl"
    hook_script = root / "lifecycle_hook.py"
    hook_script.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(marker_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    hook_script.chmod(0o700)
    cmd_str = f"{sys.executable} {hook_script}"

    trace_flag = f"--trace={trace_path}"
    expected_metas = []
    expected_version = None

    for subcmd, binding_id, event_name, matcher in HOOK_CASES:
        args = [
            "codex", trace_flag, "app-server", "hooks", subcmd,
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", cmd_str,
            "--matcher", matcher,
            "--timeout", "2",
            "--trust",
        ]
        if expected_version is not None:
            args.extend(["--expected-version", expected_version])
        res = run_cli(binary, args, env=env_1, cwd=proj_a)
        assert res.returncode == 0, (subcmd, res.stderr, res.stdout)
        payload = json.loads(res.stdout)
        expected_meta = {
            "harness": "codex",
            "namespace": "app-server",
            "binding": binding_id,
            "implementation": "app-server",
            "outcome": "confirmed",
        }
        assert payload["meta"] == expected_meta, payload
        assert payload["result"]["event"] == event_name, payload
        assert Path(payload["result"]["sourcePath"]).resolve() == cfg_1.resolve(), payload
        assert payload["result"]["trustStatus"] == "trusted", payload
        expected_version = payload["result"]["configVersion"]
        expected_metas.append(expected_meta)

    # Rejected writes (stale version / disabled hooks) must leave target configs byte-for-byte identical.
    cfg_after_reg = cfg_1.read_bytes()
    for subcmd, _, _, _ in HOOK_CASES:
        stale = run_cli(
            binary,
            [
                "codex", "app-server", "hooks", subcmd,
                "--codex-home", str(codex_home_1), "--project", str(proj_a),
                "--command", "echo nope", "--expected-version", "stale-version",
            ],
            env=env_1,
            cwd=proj_a,
        )
        assert stale.returncode != 0 and not stale.stdout
        disabled = run_cli(
            binary,
            [
                "codex", "app-server", "hooks", subcmd,
                "--codex-home", str(disabled_home), "--project", str(proj_a),
                "--command", "echo nope",
            ],
            env=env_1,
            cwd=proj_a,
        )
        assert disabled.returncode != 0 and not disabled.stdout

    assert cfg_1.read_bytes() == cfg_after_reg
    assert disabled_cfg.read_text(encoding="utf-8") == "[features]\nhooks = false\n"

    # Preexisting config and project trees remain clean; distinct codex_home_2 has zero hooks.
    cfg_1_text = cfg_1.read_text(encoding="utf-8")
    assert 'persistence = "save-all"' in cfg_1_text
    assert "^resume$" in cfg_1_text
    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert cfg_2.read_bytes() == baseline_cfg_2

    with stdio_app_server(proj_a, env_2, client_name="cln-lifecycle-home2") as client_2:
        listed_2, _ = client_2.request("hooks/list", {"cwds": [str(proj_a), str(proj_b)]})
        assert all(entry["hooks"] == [] for entry in listed_2["data"]), listed_2
        run_stdio_turn(client_2, server, proj_a, "home2-check")

    # Restoring codex_home_1/config.toml clears all 5 registered hooks from hooks/list and execution.
    cfg_1.write_text(baseline_cfg_1, encoding="utf-8")
    with stdio_app_server(proj_a, env_1, client_name="cln-lifecycle-restored") as client_1:
        listed_1, _ = client_1.request("hooks/list", {"cwds": [str(proj_a), str(proj_b)]})
        for entry in listed_1["data"]:
            assert len(entry["hooks"]) == 1 and entry["hooks"][0]["matcher"] == "^resume$", entry
        run_stdio_turn(client_1, server, proj_a, "restored-check")

    assert not marker_log.exists(), marker_log.read_text(encoding="utf-8")
    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert not server.unexpected

    records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    for expected in expected_metas:
        assert expected in records, (expected, records)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="hcx-cln-lc-") as tmp, loopback_responses_server() as server:
        check_cleanup(binary, trace_arg, Path(tmp).resolve(), server)
