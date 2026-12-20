"""Verify Codex PreCompact hook registration, trust gating, observation, and veto over isolated stdio app-server."""

MEMBERS = ['hooks.pre_compact.veto']

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
from codex_hook_fixture import LocalResponses, AppServerClient, run_cli, read_jsonl, hook_notifications
import subprocess
import sys
import tempfile
import threading

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

sys.dont_write_bytecode = True

EXPECTED_VERSION = f"codex-cli {REVISION}"


def write_hook_scripts(codex_home, project):
    pc_log = codex_home / "pre-compact.jsonl"
    auto_log = codex_home / "pre-compact-auto.jsonl"
    untrusted_log = codex_home / "pre-compact-untrusted.jsonl"
    mode_file = codex_home / "pre-compact-mode.txt"

    pc_hook = codex_home / "pre-compact-hook.py"
    auto_hook = codex_home / "pre-compact-auto-hook.py"
    untrusted_hook = codex_home / "pre-compact-untrusted-hook.py"

    pc_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "PreCompact", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(pc_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
mode = Path({json.dumps(str(mode_file))}).read_text(encoding="utf-8").strip()
if mode == "veto":
    print(json.dumps({{"continue": False, "stopReason": "fixture-pre-compact-veto"}}))
else:
    print("observed compact trigger:", event["trigger"])
""",
        encoding="utf-8",
    )
    pc_hook.chmod(0o700)

    auto_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(auto_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    auto_hook.chmod(0o700)

    untrusted_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(untrusted_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{"continue": False, "stopReason": "untrusted-should-not-run"}}))
""",
        encoding="utf-8",
    )
    untrusted_hook.chmod(0o700)

    return pc_hook, auto_hook, untrusted_hook, pc_log, auto_log, untrusted_log, mode_file


def check(binary, trace_path, root, server):
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    project = root / "project"
    for path in (home, codex_home, tmpdir, project):
        path.mkdir()

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmpdir),
        "CODEX_HOME": str(codex_home),
        "CODEX_SQLITE_HOME": str(codex_home),
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
    }
    trace_file = trace_path if trace_path is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    trace_flag = f"--trace={trace_file}"

    version = subprocess.run(
        ["codex", "--version"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    ).stdout.strip()
    assert version == EXPECTED_VERSION, f"Expected {EXPECTED_VERSION}, got {version!r}"

    # Verify help and bindings discovery before config setup.
    help_res = run_cli(binary, ["codex", "--trace", "app-server", "hooks", "pre-compact", "--help"], env=env, cwd=project)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server hooks pre-compact" in help_res.stdout, help_res.stdout
    for flag in ("--codex-home", "--command", "--matcher", "--timeout", "--project", "--expected-version", "--trust"):
        assert flag in help_res.stdout, (flag, help_res.stdout)
    assert not help_res.stderr

    caps_res = run_cli(binary, ["codex", "bindings"], env=env, cwd=project)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["hooks.pre_compact.veto"]
    assert entry["implemented"] is True, entry
    assert entry["command"] == "app-server hooks pre-compact", entry
    assert entry["contract"]["effect"] == "edit", entry
    assert caps["commands"]["app-server hooks pre-compact"] == "hooks.pre_compact.veto", caps["commands"]

    # Seed isolated offline config with local mock provider and a preexisting PreCompact hook.
    preexisting_cmd = json.dumps(f"{sys.executable} -c 'pass'")
    (codex_home / "config.toml").write_text(
        f"""model = "mock-model"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "read-only"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.mock_provider]
name = "Local mock responses provider"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[[hooks.PreCompact]]
matcher = "^preexisting-unused$"

[[hooks.PreCompact.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
""",
        encoding="utf-8",
    )

    # 1. Rejected inputs fail closed before touching config.
    bad_cases = [
        ["codex", "app-server", "hooks", "pre-compact", "--command", "echo ok", "--project", str(project)],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(root / "missing-home"), "--command", "echo ok", "--project", str(project)],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "   ", "--project", str(project)],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "echo ok", "--matcher", "   ", "--project", str(project)],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "echo ok", "--timeout", "0", "--project", str(project)],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "echo ok", "--project", str(root / "missing")],
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "echo ok", "--expected-version", "stale-version-token", "--project", str(project)],
    ]
    for bad in bad_cases:
        res = run_cli(binary, bad, env=env, cwd=project)
        assert res.returncode != 0, f"Expected failure for {bad}, got rc=0: {res.stdout}"

    # Verify version gating rejects mismatched Codex CLI revision.
    stale_bin_dir = root / "stale_bin"
    stale_bin_dir.mkdir()
    fake_codex = stale_bin_dir / "codex"
    fake_codex.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n", encoding="utf-8")
    fake_codex.chmod(0o700)
    gated = run_cli(
        binary,
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(codex_home), "--command", "echo ok", "--project", str(project)],
        env=dict(env, PATH=f"{stale_bin_dir}:{env['PATH']}"),
        cwd=project,
    )
    assert gated.returncode != 0 and not gated.stdout, (gated.returncode, gated.stdout, gated.stderr)

    # Verify explicit [features].hooks = false is rejected without overwriting config.
    disabled_home = root / "disabled_home"
    disabled_home.mkdir()
    disabled_cfg = disabled_home / "config.toml"
    disabled_cfg.write_text("[features]\nhooks = false\n", encoding="utf-8")
    disabled_res = run_cli(
        binary,
        ["codex", "app-server", "hooks", "pre-compact", "--codex-home", str(disabled_home), "--command", "echo ok", "--project", str(project)],
        env=env,
        cwd=project,
    )
    assert disabled_res.returncode != 0 and "explicitly disabled" in disabled_res.stderr, disabled_res.stderr
    assert disabled_cfg.read_text(encoding="utf-8") == "[features]\nhooks = false\n"

    pc_hook, auto_hook, untrusted_hook, pc_log, auto_log, untrusted_log, mode_file = write_hook_scripts(
        codex_home, project
    )
    pc_cmd = f"{sys.executable} {pc_hook}"
    auto_cmd = f"{sys.executable} {auto_hook}"
    untrusted_cmd = f"{sys.executable} {untrusted_hook}"
    config_path = (codex_home / "config.toml").resolve()

    # 2. Register trusted PreCompact hook matching manual trigger via harnctl.
    pc_cli = run_cli(
        binary,
        [
            "codex",
            trace_flag,
            "app-server",
            "hooks",
            "pre-compact",
            "--codex-home",
            str(codex_home),
            "--command",
            pc_cmd,
            "--matcher",
            "^manual$",
            "--timeout",
            "10",
            "--project",
            str(project),
            "--trust",
        ],
        env=env,
        cwd=project,
    )
    assert pc_cli.returncode == 0, f"pre-compact failed:\nstdout={pc_cli.stdout}\nstderr={pc_cli.stderr}"
    pc_payload = json.loads(pc_cli.stdout)
    assert pc_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server", "binding": "hooks.pre_compact.veto",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, pc_payload
    pc_res = pc_payload["result"]
    assert pc_res["event"] == "PreCompact", pc_res
    assert pc_res["command"] == pc_cmd, pc_res
    assert pc_res["matcher"] == "^manual$", pc_res
    assert pc_res["timeoutSec"] == 10, pc_res
    assert Path(pc_res["sourcePath"]).resolve() == config_path, pc_res
    assert pc_res["enabled"] is True, pc_res
    assert pc_res["trustStatus"] == "trusted", pc_res
    assert pc_res["key"] and pc_res["currentHash"] and pc_res["configVersion"], pc_res

    config_text = config_path.read_text(encoding="utf-8")
    assert "^preexisting-unused$" in config_text, config_text
    assert 'model_provider = "mock_provider"' in config_text, config_text

    # 3. Register trusted non-matching (^auto$) hook with matching --expected-version.
    auto_cli = run_cli(
        binary,
        [
            "codex",
            "app-server",
            "hooks",
            "pre-compact",
            "--codex-home",
            str(codex_home),
            "--command",
            auto_cmd,
            "--matcher",
            "^auto$",
            "--timeout",
            "10",
            "--project",
            str(project),
            "--expected-version",
            pc_res["configVersion"],
            "--trust",
        ],
        env=env,
        cwd=project,
    )
    assert auto_cli.returncode == 0, f"auto matcher register failed:\n{auto_cli.stderr}"
    auto_res = json.loads(auto_cli.stdout)["result"]
    assert auto_res["matcher"] == "^auto$", auto_res
    assert auto_res["trustStatus"] == "trusted", auto_res

    # Stale --expected-version from step 2 must now be rejected.
    stale_cli = run_cli(
        binary,
        [
            "codex",
            "app-server",
            "hooks",
            "pre-compact",
            "--codex-home",
            str(codex_home),
            "--command",
            untrusted_cmd,
            "--project",
            str(project),
            "--expected-version",
            pc_res["configVersion"],
        ],
        env=env,
        cwd=project,
    )
    assert stale_cli.returncode != 0, f"Expected stale version rejection, got rc=0: {stale_cli.stdout}"

    # 4. Register untrusted PreCompact hook (no --trust): must stay untrusted and NOT run.
    untrusted_cli = run_cli(
        binary,
        [
            "codex",
            "app-server",
            "hooks",
            "pre-compact",
            "--codex-home",
            str(codex_home),
            "--command",
            untrusted_cmd,
            "--project",
            str(project),
        ],
        env=env,
        cwd=project,
    )
    assert untrusted_cli.returncode == 0, f"untrusted register failed:\n{untrusted_cli.stderr}"
    untrusted_res = json.loads(untrusted_cli.stdout)["result"]
    assert untrusted_res["trustStatus"] == "untrusted", untrusted_res
    assert untrusted_res["key"] != pc_res["key"], (untrusted_res, pc_res)

    # 5. Start real isolated Codex app-server WITHOUT bypass_hook_trust and verify:
    #    (a) Veto mode (`continue: false`) stops compaction before calling mock Responses endpoint
    #    (b) Allow mode (plain stdout) observes trigger and completes compaction
    #    (c) Non-matching (^auto$) and untrusted hooks do NOT execute
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://", "--strict-config"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    client = AppServerClient(proc)
    try:
        init_res, _ = client.request(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-codex-hook-compact-test", "version": "0.1.0"},
                "capabilities": None,
            },
        )
        assert isinstance(init_res, dict) and init_res, init_res
        client.notify("initialized")

        thread_res, thread_notes = client.request(
            "thread/start",
            {
                "model": "mock-model",
                "modelProvider": "mock_provider",
                "cwd": str(project),
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        thread_id = thread_res["thread"]["id"]
        assert thread_id, thread_res

        # Seed one completed turn so compaction has history.
        seed_res, seed_notes = client.request(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "seed-compact-history"}],
            },
        )
        seed_turn_id = seed_res["turn"]["id"]
        client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == seed_turn_id,
            initial=thread_notes + seed_notes,
        )
        with server.lock:
            assert len(server.requests) == 1, server.requests
            server.requests.clear()

        # (a) Veto manual compaction via PreCompact `continue: false`.
        mode_file.write_text("veto", encoding="utf-8")
        veto_res, veto_notes = client.request("thread/compact/start", {"threadId": thread_id})
        assert veto_res == {}, veto_res
        veto_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("threadId") == thread_id,
            initial=veto_notes,
        )
        veto_started = hook_notifications(veto_events, "hook/started", "preCompact")
        veto_completed = hook_notifications(veto_events, "hook/completed", "preCompact")
        assert len(veto_started) == 1 and len(veto_completed) == 1, (veto_started, veto_completed)
        assert veto_completed[0]["threadId"] == thread_id, veto_completed[0]
        assert veto_completed[0]["run"]["status"] == "stopped", veto_completed[0]
        assert Path(veto_completed[0]["run"]["sourcePath"]).resolve() == config_path, veto_completed[0]
        assert any(
            e.get("kind") == "stop" and e.get("text") == "fixture-pre-compact-veto"
            for e in veto_completed[0]["run"].get("entries", [])
        ), veto_completed[0]
        assert not any(
            m.get("method") == "item/completed"
            and m.get("params", {}).get("item", {}).get("type") == "contextCompaction"
            for m in veto_events
        ), veto_events
        assert not any(m.get("method") == "thread/compacted" for m in veto_events), veto_events
        veto_turn = veto_events[-1]["params"]["turn"]
        assert veto_turn["status"] in ("interrupted", "failed"), veto_turn

        with server.lock:
            veto_requests = list(server.requests)
        assert not veto_requests, f"Vetoed compaction still hit mock Responses endpoint: {veto_requests}"

        # (b) Allow manual compaction (observation only) and confirm compaction completes.
        mode_file.write_text("allow", encoding="utf-8")
        allow_res, allow_notes = client.request("thread/compact/start", {"threadId": thread_id})
        assert allow_res == {}, allow_res
        allow_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("threadId") == thread_id,
            initial=allow_notes,
        )
        allow_started = hook_notifications(allow_events, "hook/started", "preCompact")
        allow_completed = hook_notifications(allow_events, "hook/completed", "preCompact")
        assert len(allow_started) == 1 and len(allow_completed) == 1, (allow_started, allow_completed)
        assert allow_completed[0]["threadId"] == thread_id, allow_completed[0]
        assert allow_completed[0]["run"]["status"] == "completed", allow_completed[0]
        assert any(
            m.get("method") == "item/completed"
            and m.get("params", {}).get("item", {}).get("type") == "contextCompaction"
            for m in allow_events
        ), allow_events
        allow_turn = allow_events[-1]["params"]["turn"]
        assert allow_turn["status"] == "completed" and allow_turn["error"] is None, allow_turn

        with server.lock:
            allow_requests = list(server.requests)
            server.requests.clear()
        assert len(allow_requests) == 1, allow_requests

        pc_entries = read_jsonl(pc_log)
        assert len(pc_entries) == 2, pc_entries
        for entry_ev in pc_entries:
            assert entry_ev["session_id"] == thread_id, entry_ev
            assert entry_ev["hook_event_name"] == "PreCompact", entry_ev
            assert entry_ev["trigger"] == "manual", entry_ev
            assert entry_ev["model"] == "mock-model", entry_ev
            assert isinstance(entry_ev.get("turn_id"), str) and entry_ev["turn_id"], entry_ev
        assert read_jsonl(auto_log) == [], "Non-matching ^auto$ hook executed!"
        assert read_jsonl(untrusted_log) == [], "Untrusted PreCompact hook executed!"
        assert not server.unexpected, f"Unexpected HTTP requests: {server.unexpected}"

        client.close()
    except Exception:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        raise

    trace_records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert {
        "harness": "codex",
        "namespace": "app-server", "binding": "hooks.pre_compact.veto",
        "implementation": "app-server",
        "outcome": "confirmed",
    } in trace_records, trace_records

    print(
        f"{EXPECTED_VERSION} verified harnctl PreCompact hook registration, trust approval, "
        "readback, manual trigger observation, and continue=false veto."
    )


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), LocalResponses) as server:
        server.lock = threading.Lock()
        server.requests = []
        server.unexpected = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(binary, trace_arg, Path(tmp).resolve(), server)
        finally:
            server.shutdown()
