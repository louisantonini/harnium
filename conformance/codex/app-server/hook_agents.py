"""Verify Codex 0.179.0 SubagentStart and SubagentStop lifecycle observation hook registration and execution."""

MEMBERS = ['hooks.subagent_start.observe', 'hooks.subagent_stop.observe']

import json
import os
from pathlib import Path
from codex_hook_fixture import AppServerClient, run_cli, read_jsonl
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import codex_fixture

EXPECTED_VERSION = "codex-cli 0.179.0"


def ev_namespaced_call(call_id, namespace, name, arguments):
    if not isinstance(arguments, str):
        arguments = json.dumps(arguments)
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "function_call",
            "call_id": call_id,
            "namespace": namespace,
            "name": name,
            "arguments": arguments,
        },
    }


def tool_call_response(call_id, namespace, name, arguments, response_id):
    return [
        codex_fixture.ev_response_created(response_id),
        ev_namespaced_call(call_id, namespace, name, arguments),
        codex_fixture.ev_completed(response_id),
    ]


def parse_spawned_agent_id(raw_output):
    parsed = json.loads(raw_output)
    agent_id = parsed.get("agent_id")
    assert isinstance(agent_id, str) and len(agent_id) == 36, parsed
    return agent_id


def write_observer_scripts(codex_home, project):
    start_log = codex_home / "subagent-start.jsonl"
    stop_log = codex_home / "subagent-stop.jsonl"
    all_start_log = codex_home / "subagent-start-all.jsonl"
    all_stop_log = codex_home / "subagent-stop-all.jsonl"
    untrusted_start_log = codex_home / "untrusted-subagent-start.jsonl"
    untrusted_stop_log = codex_home / "untrusted-subagent-stop.jsonl"

    start_hook = codex_home / "observe-subagent-start.py"
    stop_hook = codex_home / "observe-subagent-stop.py"
    all_start_hook = codex_home / "observe-subagent-start-all.py"
    all_stop_hook = codex_home / "observe-subagent-stop-all.py"
    untrusted_start_hook = codex_home / "untrusted-subagent-start.py"
    untrusted_stop_hook = codex_home / "untrusted-subagent-stop.py"

    for hook_path, log_path, expected_event in (
        (start_hook, start_log, "SubagentStart"),
        (stop_hook, stop_log, "SubagentStop"),
        (all_start_hook, all_start_log, "SubagentStart"),
        (all_stop_hook, all_stop_log, "SubagentStop"),
    ):
        hook_path.write_text(
            f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == {expected_event!r}, event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(log_path))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
            encoding="utf-8",
        )
        hook_path.chmod(0o700)

    for hook_path, log_path in (
        (untrusted_start_hook, untrusted_start_log),
        (untrusted_stop_hook, untrusted_stop_log),
    ):
        hook_path.write_text(
            f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(log_path))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
            encoding="utf-8",
        )
        hook_path.chmod(0o700)

    return (
        start_hook,
        stop_hook,
        all_start_hook,
        all_stop_hook,
        untrusted_start_hook,
        untrusted_stop_hook,
        start_log,
        stop_log,
        all_start_log,
        all_stop_log,
        untrusted_start_log,
        untrusted_stop_log,
    )


def check_real_codex(binary, trace_path):
    spawned = {}
    spawned_lock = threading.Lock()
    resp_seq = 0

    def next_resp_id():
        nonlocal resp_seq
        with spawned_lock:
            resp_seq += 1
            return f"resp_hook_agent_{resp_seq}"

    def responder(captured):
        user_blob = "\n".join(captured.input_texts(role="user"))
        outputs = captured.function_call_outputs()
        rid = next_resp_id()

        if "PARENT_HOOK_AGENTS_PROBE" in user_blob:
            if "spawn_worker" not in outputs:
                return tool_call_response(
                    "spawn_worker",
                    "multi_agent_v1",
                    "spawn_agent",
                    {"message": "WORKER_CHILD_PROBE", "agent_type": "worker"},
                    rid,
                )
            if "spawn_explorer" not in outputs:
                with spawned_lock:
                    spawned["worker"] = parse_spawned_agent_id(outputs["spawn_worker"])
                return tool_call_response(
                    "spawn_explorer",
                    "multi_agent_v1",
                    "spawn_agent",
                    {"message": "EXPLORER_CHILD_PROBE", "agent_type": "explorer"},
                    rid,
                )
            if "wait_both" not in outputs:
                w = parse_spawned_agent_id(outputs["spawn_worker"])
                e = parse_spawned_agent_id(outputs["spawn_explorer"])
                with spawned_lock:
                    spawned["worker"] = w
                    spawned["explorer"] = e
                return tool_call_response(
                    "wait_both",
                    "multi_agent_v1",
                    "wait_agent",
                    {"targets": [w, e], "timeout_ms": 15000},
                    rid,
                )
            return codex_fixture.text_response("parent-all-done", response_id=rid, item_id=f"msg_{rid}")

        if "WORKER_CHILD_PROBE" in user_blob:
            return codex_fixture.text_response("worker-child-done", response_id=rid, item_id=f"msg_{rid}")

        if "EXPLORER_CHILD_PROBE" in user_blob:
            return codex_fixture.text_response("explorer-child-done", response_id=rid, item_id=f"msg_{rid}")

        return codex_fixture.text_response("unexpected-fallback", response_id=rid, item_id=f"msg_{rid}")

    preexisting_cmd = json.dumps(f"{sys.executable} -c 'pass'")
    extra_config = f"""[agents]
max_depth = 2
max_threads = 6

[[hooks.SubagentStart]]
matcher = "^preexisting$"

[[hooks.SubagentStart.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5

[[hooks.SubagentStop]]
matcher = "^preexisting$"

[[hooks.SubagentStop.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
"""

    with codex_fixture.CodexFixture(responder=responder, extra_config=extra_config) as fx:
        version = fx.run("--version").stdout.strip()
        assert version == EXPECTED_VERSION, f"Expected {EXPECTED_VERSION}, got {version!r}"

        trace_file = trace_path if trace_path is not None else fx.root / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)
        trace_flag = f"--trace={trace_file}"

        # 1. Help output and no trace on --help.
        for subcmd in ("subagent-start", "subagent-stop"):
            help_res = run_cli(
                binary,
                ["codex", "--trace", "app-server", "hooks", subcmd, "--help"],
                env=fx.env,
                cwd=fx.project,
            )
            assert help_res.returncode == 0, help_res.stderr
            assert "--codex-home <DIR>" in help_res.stdout
            assert "--command <CMD>" in help_res.stdout
            assert "--matcher <REGEX>" in help_res.stdout
            assert "--trust" in help_res.stdout
            assert not help_res.stderr

        # 2. Capabilities discovery advertises observation-only subagent hook operations
        #    and leaves injection/continuation/stop operations unimplemented.
        caps_res = run_cli(binary, ["codex", "capabilities"], env=fx.env, cwd=fx.project)
        assert caps_res.returncode == 0, caps_res.stderr
        caps = json.loads(caps_res.stdout)["result"]
        assert caps["commands"]["app-server hooks subagent-start"] == "hooks.subagent_start.observe"
        assert caps["commands"]["app-server hooks subagent-stop"] == "hooks.subagent_stop.observe"
        for op_name in ("hooks.subagent_start.observe", "hooks.subagent_stop.observe"):
            entry = caps["reference"][op_name]
            assert entry["implemented"] is True, (op_name, entry)
            assert entry["verified"] is True, (op_name, entry)
            assert entry["available"] is True, (op_name, entry)
            assert entry["interface"] == "App Server (stdio)", (op_name, entry)
        for unimpl in (
            "hooks.subagent_start.inject_context",
            "hooks.subagent_stop.continue_work",
            "hooks.subagent_stop.stop",
        ):
            assert caps["reference"][unimpl]["implemented"] is False, unimpl

        # 3. Rejected inputs fail closed before modifying config.toml.
        config_path = (fx.codex_home / "config.toml").resolve()
        before_bad = config_path.read_text(encoding="utf-8")
        for subcmd in ("subagent-start", "subagent-stop"):
            bad_cases = [
                ["codex", "app-server", "hooks", subcmd, "--command", "echo ok", "--project", str(fx.project)],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.root / "missing-home"), "--command", "echo ok", "--project", str(fx.project)],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home), "--command", "   ", "--project", str(fx.project)],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home), "--command", "echo ok", "--matcher", "   ", "--project", str(fx.project)],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home), "--command", "echo ok", "--timeout", "0", "--project", str(fx.project)],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home), "--command", "echo ok", "--project", str(fx.root / "missing-proj")],
                ["codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home), "--command", "echo ok", "--expected-version", "stale-version", "--project", str(fx.project)],
            ]
            for bad in bad_cases:
                res = run_cli(binary, bad, env=fx.env, cwd=fx.project)
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
        assert config_path.read_text(encoding="utf-8") == before_bad

        (
            start_hook,
            stop_hook,
            all_start_hook,
            all_stop_hook,
            untrusted_start_hook,
            untrusted_stop_hook,
            start_log,
            stop_log,
            all_start_log,
            all_stop_log,
            untrusted_start_log,
            untrusted_stop_log,
        ) = write_observer_scripts(fx.codex_home, fx.project)
        start_cmd = f"{sys.executable} {start_hook}"
        stop_cmd = f"{sys.executable} {stop_hook}"
        all_start_cmd = f"{sys.executable} {all_start_hook}"
        all_stop_cmd = f"{sys.executable} {all_stop_hook}"
        untrusted_start_cmd = f"{sys.executable} {untrusted_start_hook}"
        untrusted_stop_cmd = f"{sys.executable} {untrusted_stop_hook}"

        # 4. Register SubagentStart observer hook scoped to ^worker$ with opt-in --trust.
        start_cli = run_cli(
            binary,
            [
                "codex",
                trace_flag,
                "app-server",
                "hooks",
                "subagent-start",
                "--codex-home",
                str(fx.codex_home),
                "--command",
                start_cmd,
                "--matcher",
                "^worker$",
                "--timeout",
                "10",
                "--project",
                str(fx.project),
                "--trust",
            ],
            env=fx.env,
            cwd=fx.project,
        )
        assert start_cli.returncode == 0, f"subagent-start failed:\nstdout={start_cli.stdout}\nstderr={start_cli.stderr}"
        start_payload = json.loads(start_cli.stdout)
        assert start_payload["meta"] == {
            "harness": "codex",
            "capability": "hooks.subagent_start.observe",
            "implementation": "app-server",
            "outcome": "confirmed",
        }, start_payload
        start_res = start_payload["result"]
        assert start_res["event"] == "SubagentStart", start_res
        assert start_res["command"] == start_cmd, start_res
        assert start_res["matcher"] == "^worker$", start_res
        assert start_res["timeoutSec"] == 10, start_res
        assert Path(start_res["sourcePath"]).resolve() == config_path, start_res
        assert start_res["enabled"] is True, start_res
        assert start_res["trustStatus"] == "trusted", start_res
        assert start_res["key"] and start_res["currentHash"] and start_res["configVersion"], start_res

        # Verify preexisting hooks and unrelated config keys were preserved.
        config_text = config_path.read_text(encoding="utf-8")
        assert "^preexisting$" in config_text, config_text
        assert 'model_provider = "local"' in config_text, config_text

        # 5. Register SubagentStop observer hook scoped to ^worker$ with matching --expected-version and --trust.
        stop_cli = run_cli(
            binary,
            [
                "codex",
                trace_flag,
                "app-server",
                "hooks",
                "subagent-stop",
                "--codex-home",
                str(fx.codex_home),
                "--command",
                stop_cmd,
                "--matcher",
                "^worker$",
                "--timeout",
                "10",
                "--project",
                str(fx.project),
                "--expected-version",
                start_res["configVersion"],
                "--trust",
            ],
            env=fx.env,
            cwd=fx.project,
        )
        assert stop_cli.returncode == 0, f"subagent-stop failed:\nstdout={stop_cli.stdout}\nstderr={stop_cli.stderr}"
        stop_payload = json.loads(stop_cli.stdout)
        assert stop_payload["meta"] == {
            "harness": "codex",
            "capability": "hooks.subagent_stop.observe",
            "implementation": "app-server",
            "outcome": "confirmed",
        }, stop_payload
        stop_res = stop_payload["result"]
        assert stop_res["event"] == "SubagentStop", stop_res
        assert stop_res["command"] == stop_cmd, stop_res
        assert stop_res["matcher"] == "^worker$", stop_res
        assert stop_res["timeoutSec"] == 10, stop_res
        assert Path(stop_res["sourcePath"]).resolve() == config_path, stop_res
        assert stop_res["enabled"] is True, stop_res
        assert stop_res["trustStatus"] == "trusted", stop_res

        # Reusing stale config version is rejected.
        stale_cli = run_cli(
            binary,
            [
                "codex",
                "app-server",
                "hooks",
                "subagent-stop",
                "--codex-home",
                str(fx.codex_home),
                "--command",
                untrusted_stop_cmd,
                "--project",
                str(fx.project),
                "--expected-version",
                start_res["configVersion"],
            ],
            env=fx.env,
            cwd=fx.project,
        )
        assert stale_cli.returncode != 0 and not stale_cli.stdout

        # 6. Register match-all (no --matcher) trusted observer hooks and untrusted hooks (no --trust).
        for subcmd, cmd_str, event_name in (
            ("subagent-start", all_start_cmd, "SubagentStart"),
            ("subagent-stop", all_stop_cmd, "SubagentStop"),
        ):
            res = run_cli(
                binary,
                [
                    "codex",
                    "app-server",
                    "hooks",
                    subcmd,
                    "--codex-home",
                    str(fx.codex_home),
                    "--command",
                    cmd_str,
                    "--project",
                    str(fx.project),
                    "--trust",
                ],
                env=fx.env,
                cwd=fx.project,
            )
            assert res.returncode == 0, res.stderr
            body = json.loads(res.stdout)["result"]
            assert body["event"] == event_name, body
            assert body["matcher"] is None, body
            assert body["trustStatus"] == "trusted", body

        for subcmd, cmd_str, event_name in (
            ("subagent-start", untrusted_start_cmd, "SubagentStart"),
            ("subagent-stop", untrusted_stop_cmd, "SubagentStop"),
        ):
            res = run_cli(
                binary,
                [
                    "codex",
                    "app-server",
                    "hooks",
                    subcmd,
                    "--codex-home",
                    str(fx.codex_home),
                    "--command",
                    cmd_str,
                    "--project",
                    str(fx.project),
                ],
                env=fx.env,
                cwd=fx.project,
            )
            assert res.returncode == 0, res.stderr
            body = json.loads(res.stdout)["result"]
            assert body["event"] == event_name, body
            assert body["trustStatus"] == "untrusted", body

        # 7. Run real isolated Codex 0.179.0 app-server WITHOUT bypass_hook_trust and spawn both
        #    a matching "worker" subagent and a non-matching "explorer" subagent.
        proc = subprocess.Popen(
            ["codex", "app-server", "--listen", "stdio://", "--strict-config"],
            cwd=fx.project,
            env=fx.env,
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
                    "clientInfo": {"name": "harnctl-codex-hook-agents-test", "version": "0.1.0"},
                    "capabilities": None,
                },
            )
            assert isinstance(init_res, dict) and init_res, init_res
            client.notify("initialized")

            thread_res, thread_notes = client.request(
                "thread/start",
                {
                    "cwd": str(fx.project),
                    "approvalPolicy": "never",
                    "sandbox": "read-only",
                    "ephemeral": False,
                },
            )
            parent_thread_id = thread_res["thread"]["id"]
            assert parent_thread_id, thread_res

            turn_res, turn_notes = client.request(
                "turn/start",
                {
                    "threadId": parent_thread_id,
                    "input": [{"type": "text", "text": "PARENT_HOOK_AGENTS_PROBE"}],
                },
            )
            turn_id = turn_res["turn"]["id"]
            events = client.read_until(
                lambda m: m.get("method") == "turn/completed"
                and m.get("params", {}).get("turn", {}).get("id") == turn_id,
                initial=thread_notes + turn_notes,
            )
            done_turn = events[-1]["params"]["turn"]
            assert done_turn["status"] == "completed" and done_turn["error"] is None, done_turn

            client.close()
        except Exception:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            raise

        assert not fx.server.unexpected_requests, fx.server.unexpected_requests
        worker_id = spawned["worker"]
        explorer_id = spawned["explorer"]
        assert worker_id != explorer_id

        start_entries = read_jsonl(start_log)
        assert len(start_entries) == 1, f"Expected 1 worker SubagentStart event, got {start_entries}"
        start_ev = start_entries[0]
        assert start_ev["hook_event_name"] == "SubagentStart", start_ev
        assert start_ev["agent_id"] == worker_id, start_ev
        assert start_ev["agent_type"] == "worker", start_ev
        assert start_ev["turn_id"], start_ev
        assert start_ev["session_id"], start_ev
        assert Path(start_ev["cwd"]).resolve() == fx.project.resolve(), start_ev
        if start_ev.get("transcript_path") is not None:
            assert Path(start_ev["transcript_path"]).is_file(), start_ev

        stop_entries = read_jsonl(stop_log)
        assert len(stop_entries) == 1, f"Expected 1 worker SubagentStop event, got {stop_entries}"
        stop_ev = stop_entries[0]
        assert stop_ev["hook_event_name"] == "SubagentStop", stop_ev
        assert stop_ev["agent_id"] == worker_id, stop_ev
        assert stop_ev["agent_type"] == "worker", stop_ev
        assert stop_ev["stop_hook_active"] is False, stop_ev
        assert stop_ev["last_assistant_message"] == "worker-child-done", stop_ev
        assert Path(stop_ev["cwd"]).resolve() == fx.project.resolve(), stop_ev
        assert stop_ev["agent_transcript_path"], stop_ev
        assert Path(stop_ev["agent_transcript_path"]).is_file(), stop_ev
        assert stop_ev["transcript_path"], stop_ev
        assert Path(stop_ev["transcript_path"]).is_file(), stop_ev
        assert stop_ev["transcript_path"] != stop_ev["agent_transcript_path"], stop_ev

        # Match-all trusted hooks (no --matcher) observe both worker and explorer subagents.
        all_start_entries = read_jsonl(all_start_log)
        assert {(e["agent_id"], e["agent_type"]) for e in all_start_entries} == {
            (worker_id, "worker"),
            (explorer_id, "explorer"),
        }, all_start_entries
        all_stop_entries = read_jsonl(all_stop_log)
        assert {(e["agent_id"], e["agent_type"], e["last_assistant_message"]) for e in all_stop_entries} == {
            (worker_id, "worker", "worker-child-done"),
            (explorer_id, "explorer", "explorer-child-done"),
        }, all_stop_entries

        # Confirm observation-only: each subagent had exactly 1 model request (no continuation/stop retry).
        worker_reqs = [
            req for req in fx.server.requests
            if any("WORKER_CHILD_PROBE" in txt for txt in req.input_texts(role="user"))
            and not any("PARENT_HOOK_AGENTS_PROBE" in txt for txt in req.input_texts(role="user"))
        ]
        explorer_reqs = [
            req for req in fx.server.requests
            if any("EXPLORER_CHILD_PROBE" in txt for txt in req.input_texts(role="user"))
            and not any("PARENT_HOOK_AGENTS_PROBE" in txt for txt in req.input_texts(role="user"))
        ]
        assert len(worker_reqs) == 1, len(worker_reqs)
        assert len(explorer_reqs) == 1, len(explorer_reqs)

        # Verify untrusted hooks never ran, and explorer subagent was filtered out by ^worker$.
        assert read_jsonl(untrusted_start_log) == [], "Untrusted SubagentStart hook executed!"
        assert read_jsonl(untrusted_stop_log) == [], "Untrusted SubagentStop hook executed!"

        # Cross-check with harnctl codex subagents list that worker_id & explorer_id are real subagents.
        sub_list = run_cli(
            binary,
            ["codex", "app-server", "subagents", "list", "--project", str(fx.project), parent_thread_id],
            env=fx.env,
            cwd=fx.project,
        )
        assert sub_list.returncode == 0, sub_list.stderr
        listed_ids = {row["id"] for row in json.loads(sub_list.stdout)["result"]["data"]}
        assert listed_ids == {worker_id, explorer_id}, listed_ids

        # Verify trace receipts recorded both observation hook registrations.
        trace_lines = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
        assert start_payload["meta"] in trace_lines, trace_lines
        assert stop_payload["meta"] in trace_lines, trace_lines

        # Verify disabled [features].hooks fails closed without overwriting config.toml.
        disabled_home = fx.root / "disabled_codex"
        disabled_home.mkdir()
        disabled_cfg = disabled_home / "config.toml"
        disabled_cfg.write_text("[features]\nhooks = false\n", encoding="utf-8")
        for subcmd in ("subagent-start", "subagent-stop"):
            disabled_res = run_cli(
                binary,
                [
                    "codex",
                    "app-server",
                    "hooks",
                    subcmd,
                    "--codex-home",
                    str(disabled_home),
                    "--command",
                    "echo hi",
                    "--project",
                    str(fx.project),
                ],
                env={**fx.env, "CODEX_HOME": str(disabled_home)},
                cwd=fx.project,
            )
            assert disabled_res.returncode != 0 and not disabled_res.stdout
            assert "explicitly disabled" in disabled_res.stderr, disabled_res.stderr
        assert disabled_cfg.read_text(encoding="utf-8") == "[features]\nhooks = false\n"


def check_version_gating(binary):
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        proj = work / "proj"
        proj.mkdir()
        calls = work / "calls.jsonl"
        fake = work / "codex"
        fake.write_text(
            f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
""",
            encoding="utf-8",
        )
        fake.chmod(0o700)
        env = {"PATH": str(work), "HOME": str(work), "CODEX_HOME": str(work)}

        for subcmd in ("subagent-start", "subagent-stop"):
            gated = run_cli(
                binary,
                [
                    "codex",
                    "app-server",
                    "hooks",
                    subcmd,
                    "--codex-home",
                    str(work),
                    "--command",
                    "echo hi",
                    "--project",
                    str(proj),
                ],
                env=env,
                cwd=proj,
            )
            assert gated.returncode != 0 and not gated.stdout, (subcmd, gated.returncode, gated.stdout, gated.stderr)
        assert not calls.exists(), "version-gated subagent hook registration must not spawn codex app-server"


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    check_real_codex(binary, trace_arg)
    check_version_gating(binary)
    print(
        f"{EXPECTED_VERSION} verified harnctl SubagentStart and SubagentStop scoped lifecycle "
        "observation hook registration, trust approval, matcher scoping, and real subagent payloads."
    )
