"""Cleanup verification for PreToolUse, SessionEnd, PreCompact, SubagentStart, and SubagentStop hooks."""

MEMBERS = [
    "hooks.pre_tool_use.veto",
    "hooks.session_end.observe",
    "hooks.pre_compact.veto",
    "hooks.subagent_start.observe",
    "hooks.subagent_stop.observe",
]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import shlex
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True

import verification.fixtures.codex.codex_fixture as fx_mod

from verification.fixtures.codex.codex_hook_fixture import (
    isolated_env,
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
import verification.fixtures.codex.temp_hooks_fixture as th_mod


HOOK_CASES = (
    ("pre-tool-use", "hooks.pre_tool_use.veto", "PreToolUse", "Bash"),
    ("session-end", "hooks.session_end.observe", "SessionEnd", "^other$"),
    ("pre-compact", "hooks.pre_compact.veto", "PreCompact", "^manual$"),
    ("subagent-start", "hooks.subagent_start.observe", "SubagentStart", "^worker$"),
    ("subagent-stop", "hooks.subagent_stop.observe", "SubagentStop", "^worker$"),
)


def _ev_namespaced_call(call_id, namespace, name, arguments):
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


class LifecycleResponsesServer:
    """Loopback Responses SSE server supporting exec_command, subagent spawn/wait, and compaction."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests = []
        self.unexpected = []
        self.current_cwd = None
        self._counter = 0
        self._httpd = None
        self._thread = None

    @property
    def server_port(self):
        return self._httpd.server_port

    def _next_id(self):
        with self.lock:
            self._counter += 1
            return self._counter

    def _build_events(self, body, idx):
        raw_input = json.dumps(body.get("input", []))
        captured = fx_mod.CapturedRequest("POST", "/v1/responses", {}, b"", body)
        outputs = captured.function_call_outputs()
        user_prompts = [t for t in captured.input_texts(role="user") if not t.lstrip().startswith("<")]
        active_prompt = user_prompts[-1] if user_prompts else ""
        rid = f"resp_lc_{idx}"

        if "LC_PTU_PROBE" in active_prompt:
            if "lc_ptu_call" not in outputs:
                args_dict = {"cmd": "echo PTU_EXEC_RAN", "yield_time_ms": 1000}
                if self.current_cwd is not None:
                    args_dict["workdir"] = str(self.current_cwd)
                args = json.dumps(args_dict)
                return [
                    fx_mod.ev_response_created(rid),
                    fx_mod.ev_function_call("lc_ptu_call", "exec_command", args),
                    fx_mod.ev_completed(rid, input_tokens=10, output_tokens=5),
                ]
            return fx_mod.text_response("lc-ptu-done", response_id=rid, item_id=f"msg_{rid}")

        if "LC_SUBAGENT_PROBE" in active_prompt:
            if "lc_spawn_worker" not in outputs:
                return [
                    fx_mod.ev_response_created(rid),
                    _ev_namespaced_call(
                        "lc_spawn_worker",
                        "multi_agent_v1",
                        "spawn_agent",
                        {"message": "LC_WORKER_CHILD", "agent_type": "worker"},
                    ),
                    fx_mod.ev_completed(rid, input_tokens=10, output_tokens=5),
                ]
            if "lc_wait_worker" not in outputs:
                worker_id = json.loads(outputs["lc_spawn_worker"])["agent_id"]
                return [
                    fx_mod.ev_response_created(rid),
                    _ev_namespaced_call(
                        "lc_wait_worker",
                        "multi_agent_v1",
                        "wait_agent",
                        {"targets": [worker_id], "timeout_ms": 15000},
                    ),
                    fx_mod.ev_completed(rid, input_tokens=10, output_tokens=5),
                ]
            return fx_mod.text_response("lc-subagent-done", response_id=rid, item_id=f"msg_{rid}")

        if "LC_WORKER_CHILD" in active_prompt:
            return fx_mod.text_response("lc-worker-done", response_id=rid, item_id=f"msg_{rid}")

        if "compact" in raw_input.lower() and "seed" not in active_prompt.lower():
            return fx_mod.text_response("lc-compacted-summary", response_id=rid, item_id=f"msg_{rid}")

        return fx_mod.text_response(f"lc-ok-{idx}", response_id=rid, item_id=f"msg_{rid}")

    def __enter__(self):
        srv = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                body = json.loads(raw.decode("utf-8"))
                if not self.path.endswith("/responses"):
                    with srv.lock:
                        srv.unexpected.append((self.path, body))
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                with srv.lock:
                    srv.requests.append(body)
                idx = srv._next_id()
                payload = fx_mod.encode_sse(srv._build_events(body, idx))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
        if self._thread is not None:
            self._thread.join(timeout=5)


def _daemon_wait_compact_completed(ws, tid, timeout=15.0):
    deadline = time.monotonic() + timeout
    while True:
        for idx, notif in enumerate(ws.notifications):
            if notif.get("method") == "turn/completed" and (notif.get("params") or {}).get("threadId") == tid:
                matched = list(ws.notifications[: idx + 1])
                del ws.notifications[: idx + 1]
                return matched
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"timed out waiting for compact turn/completed on {tid}")
        ws._sock.settimeout(min(remaining, 1.0))
        try:
            msg = ws._recv()
        except OSError:
            continue
        if "method" in msg and "id" not in msg:
            ws.notifications.append(msg)


def _trigger_all_on_daemon(sock_path, server, cwd, *, expect_veto: bool):
    server.current_cwd = cwd
    ws = th_mod.DaemonWsClient(sock_path, server=server)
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
                "ephemeral": False,
            },
        )["thread"]["id"]

        # 1. PreToolUse + preexisting UserPromptSubmit
        ws.notifications.clear()
        t1 = ws.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "LC_PTU_PROBE"}]})["turn"]["id"]
        ws.wait_for_turn_completed(tid, t1, timeout=15.0)
        with server.lock:
            ptu_reqs = list(server.requests[before:])
            before = len(server.requests)
        assert len(ptu_reqs) >= 2, ptu_reqs
        ptu_out = fx_mod.CapturedRequest("POST", "/v1/responses", {}, b"", ptu_reqs[1]).function_call_outputs()["lc_ptu_call"]
        if expect_veto:
            assert "Command blocked by PreToolUse hook" in ptu_out, ptu_out
            assert "PTU_EXEC_RAN" not in ptu_out, ptu_out
        else:
            assert "PTU_EXEC_RAN" in ptu_out, ptu_out

        # 2. SubagentStart + SubagentStop (spawn worker)
        ws.notifications.clear()
        t2 = ws.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "LC_SUBAGENT_PROBE"}]})["turn"]["id"]
        ws.wait_for_turn_completed(tid, t2, timeout=20.0)

        # 3. PreCompact (vetoed before hitting Responses server when active)
        with server.lock:
            before_compact = len(server.requests)
        ws.notifications.clear()
        ws.call("thread/compact/start", {"threadId": tid})
        _daemon_wait_compact_completed(ws, tid, timeout=15.0)
        with server.lock:
            compact_reqs = list(server.requests[before_compact:])
        if expect_veto:
            assert compact_reqs == [], f"Vetoed PreCompact reached server: {compact_reqs}"
        else:
            assert len(compact_reqs) == 1, f"Expected compaction request after restore: {compact_reqs}"

        # 4. SessionEnd via thread/archive
        ws.call("thread/archive", {"threadId": tid})
        return ptu_reqs[0]
    finally:
        ws.close()


def _trigger_all_on_stdio(client, server, cwd, *, expect_veto: bool):
    server.current_cwd = cwd
    with server.lock:
        before = len(server.requests)
    thread_res, thread_notes = client.request(
        "thread/start",
        {
            "model": "mock-model",
            "modelProvider": "mock_provider",
            "cwd": str(cwd),
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "ephemeral": False,
        },
    )
    tid = thread_res["thread"]["id"]

    # 1. PreToolUse
    t1, t1_notes = client.request("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "LC_PTU_PROBE"}]})
    client.read_until(
        lambda m: m.get("method") == "turn/completed" and m.get("params", {}).get("turn", {}).get("id") == t1["turn"]["id"],
        initial=thread_notes + t1_notes,
    )
    with server.lock:
        ptu_reqs = list(server.requests[before:])
        before = len(server.requests)
    ptu_out = fx_mod.CapturedRequest("POST", "/v1/responses", {}, b"", ptu_reqs[1]).function_call_outputs()["lc_ptu_call"]
    if expect_veto:
        assert "Command blocked by PreToolUse hook" in ptu_out, ptu_out
    else:
        assert "PTU_EXEC_RAN" in ptu_out, ptu_out

    # 2. SubagentStart + SubagentStop
    t2, t2_notes = client.request("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "LC_SUBAGENT_PROBE"}]})
    client.read_until(
        lambda m: m.get("method") == "turn/completed" and m.get("params", {}).get("turn", {}).get("id") == t2["turn"]["id"],
        initial=t2_notes,
    )

    # 3. PreCompact
    with server.lock:
        before_compact = len(server.requests)
    _, c_notes = client.request("thread/compact/start", {"threadId": tid})
    client.read_until(
        lambda m: m.get("method") == "turn/completed" and m.get("params", {}).get("threadId") == tid,
        initial=c_notes,
    )
    with server.lock:
        compact_reqs = list(server.requests[before_compact:])
    if expect_veto:
        assert compact_reqs == [], compact_reqs
    else:
        assert len(compact_reqs) == 1, compact_reqs

    # 4. SessionEnd
    _, archive_notes = client.request("thread/archive", {"threadId": tid})
    return ptu_reqs[0], archive_notes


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

    untrusted_ss_log = root / "untrusted_ss.jsonl"
    untrusted_ss_script = make_context_hook_script(root / "untrusted_ss.py", untrusted_ss_log, "SessionStart", "UNTRUSTED_LC_SS")
    preexisting_cmd = json.dumps(shlex.join([sys.executable, str(untrusted_ss_script)]))
    extra_toml = f"""[history]
persistence = "save-all"

[agents]
max_depth = 2
max_threads = 6

[[hooks.SessionStart]]
matcher = "^resume$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
"""
    cfg_1 = write_local_config(codex_home_1, server.server_port, trusted_projects=(proj_a, proj_b), extra_toml=extra_toml)
    cfg_2 = write_local_config(
        codex_home_2,
        server.server_port,
        trusted_projects=(proj_a, proj_b),
        extra_toml="[agents]\nmax_depth = 2\nmax_threads = 6\n",
    )
    baseline_cfg_2 = cfg_2.read_bytes()
    disabled_cfg = disabled_home / "config.toml"
    disabled_cfg.write_text("[features]\nhooks = false\n", encoding="utf-8")

    # Seed a preexisting trusted UserPromptSubmit hook in baseline_cfg_1 to prove intended persistence.
    persist_marker = f"PERSIST_LC_UPS_{secrets.token_hex(6)}"
    persist_log = root / "persist_ups.jsonl"
    persist_cmd = shlex.join([
        sys.executable,
        str(make_context_hook_script(root / "persist_ups.py", persist_log, "UserPromptSubmit", persist_marker)),
    ])
    seed_res = run_cli(
        binary,
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(codex_home_1),
            "--project", str(proj_a),
            "--command", persist_cmd,
            "--trust",
        ],
        env=env_1,
        cwd=proj_a,
    )
    assert seed_res.returncode == 0, seed_res.stderr
    baseline_cfg_1 = cfg_1.read_text(encoding="utf-8")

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
ev_name = event.get("hook_event_name")
if ev_name == "PreToolUse":
    print(json.dumps({{
        "hookSpecificOutput": {{
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": "cleanup-lc-veto",
        }}
    }}))
elif ev_name == "PreCompact":
    print(json.dumps({{"continue": False, "stopReason": "cleanup-lc-compact-veto"}}))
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

    # Preexisting config and project trees remain clean.
    cfg_1_text = cfg_1.read_text(encoding="utf-8")
    assert 'persistence = "save-all"' in cfg_1_text
    assert "^resume$" in cfg_1_text
    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert cfg_2.read_bytes() == baseline_cfg_2

    # Positive marker evidence on codex_home_1 unix_daemon(force_exit=True): all 5 lifecycle hooks + preexisting trusted hook fire.
    with unix_daemon(root / "d_lc_active.sock", proj_a, env_1, force_exit=True):
        req_active = _trigger_all_on_daemon(root / "d_lc_active.sock", server, proj_a, expect_veto=True)
        assert persist_marker in json.dumps(req_active["input"]), req_active

    active_events = [entry["hook_event_name"] for entry in read_jsonl(marker_log)]
    assert set(active_events) == {"PreToolUse", "SubagentStart", "SubagentStop", "PreCompact", "SessionEnd"}, active_events
    assert len(active_events) == 5, active_events
    active_persist_count = len(read_jsonl(persist_log))
    assert active_persist_count >= 2, active_persist_count

    # Distinct codex_home_2 must NOT fire any of codex_home_1's hooks under identical triggers.
    with stdio_app_server(proj_a, env_2, client_name="cln-lifecycle-home2") as client_2:
        listed_2, _ = client_2.request("hooks/list", {"cwds": [str(proj_a), str(proj_b)]})
        assert all(entry["hooks"] == [] for entry in listed_2["data"]), listed_2
        req_h2, _ = _trigger_all_on_stdio(client_2, server, proj_a, expect_veto=False)
        assert persist_marker not in json.dumps(req_h2["input"]), req_h2
    assert cfg_2.read_bytes() == baseline_cfg_2
    assert len(read_jsonl(marker_log)) == 5
    assert len(read_jsonl(persist_log)) == active_persist_count

    # Restoring codex_home_1/config.toml removes all 5 registered hooks across fresh daemon & stdio,
    # while preserving preexisting untrusted (^resume$) and preexisting trusted (PERSIST_LC_UPS) hooks.
    cfg_1.write_text(baseline_cfg_1, encoding="utf-8")
    with unix_daemon(root / "d_lc_restored.sock", proj_a, env_1):
        req_d_restored = _trigger_all_on_daemon(root / "d_lc_restored.sock", server, proj_a, expect_veto=False)
        assert persist_marker in json.dumps(req_d_restored["input"]), req_d_restored

    with stdio_app_server(proj_a, env_1, client_name="cln-lifecycle-restored") as client_1:
        listed_1, _ = client_1.request("hooks/list", {"cwds": [str(proj_a), str(proj_b)]})
        for entry in listed_1["data"]:
            matchers = {h["matcher"] for h in entry["hooks"]}
            assert matchers == {"^resume$", None}, entry
        req_s_restored, _ = _trigger_all_on_stdio(client_1, server, proj_b, expect_veto=False)
        assert persist_marker in json.dumps(req_s_restored["input"]), req_s_restored

    # Zero post-restore lifecycle hook invocations; preexisting trusted hook kept firing on restored runs.
    assert len(read_jsonl(marker_log)) == 5, read_jsonl(marker_log)
    assert read_jsonl(untrusted_ss_log) == [], "Preexisting untrusted hook executed!"
    assert len(read_jsonl(persist_log)) > active_persist_count, read_jsonl(persist_log)
    assert not (codex_home_1 / "hooks.json").exists()
    assert not (codex_home_1 / "auth.json").exists()
    assert snapshot_tree(proj_a) == proj_a_before
    assert snapshot_tree(proj_b) == proj_b_before
    assert not server.unexpected

    records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    for expected in expected_metas:
        assert expected in records, (expected, records)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="hcx-cln-lc-") as tmp, LifecycleResponsesServer() as server:
        check_cleanup(binary, trace_arg, Path(tmp).resolve(), server)
