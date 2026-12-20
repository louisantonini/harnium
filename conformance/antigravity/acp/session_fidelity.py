"""Loopback conformance comparing agy acp native session responses against harnctl."""

MEMBERS = [
    "acp.session.new",
    "acp.session.fork",
    "acp.session.resume",
    "acp.session.available-commands",
    "acp.session.model",
    "acp.session.set-model",
    "acp.session.mode",
]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import threading
import time
import uuid


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class _EchoGeminiServer:
    def __init__(self):
        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                _ = self.rfile.read(length)
                chunk = {
                    "candidates": [
                        {
                            "content": {"parts": [{"text": "OK"}], "role": "model"},
                            "finishReason": "STOP",
                            "index": 0,
                        }
                    ],
                    "usageMetadata": {
                        "promptTokenCount": 6,
                        "candidatesTokenCount": 1,
                        "totalTokenCount": 7,
                    },
                }
                payload = f"data: {json.dumps(chunk)}\n\n".encode("utf-8")
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

            def log_message(self, *args):
                pass

        self._server = _ReusableServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def _rpc_call(proc, req_id, method, params, wait_updates=0.4):
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(
        (json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode("utf-8")
    )
    proc.stdin.flush()
    updates = []
    reply = None
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        timeout = wait_updates if reply is not None else max(0.05, deadline - time.monotonic())
        if not select.select([proc.stdout], [], [], timeout)[0]:
            if reply is not None:
                break
            continue
        line = proc.stdout.readline().decode("utf-8")
        if not line:
            break
        msg = json.loads(line)
        if msg.get("id") == req_id:
            if "error" in msg:
                raise AssertionError(f"{method} RPC error: {msg['error']}")
            reply = msg["result"]
        elif msg.get("method") == "session/update":
            updates.append(msg["params"])
    if reply is None:
        raise TimeoutError(f"agy acp {method} timed out")
    return reply, updates


def _open_native(env, cwd):
    proc = subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    )
    _rpc_call(proc, 1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}, wait_updates=0.05)
    return proc


def _close_native(proc):
    try:
        if proc.stdin:
            proc.stdin.close()
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
    except OSError:
        pass


def _init_dummy_auth(env, home):
    proc = _open_native(env, home)
    try:
        _rpc_call(proc, 2, "authenticate", {"methodId": "gemini-api-key"}, wait_updates=0.05)
    finally:
        _close_native(proc)


def _assert_matches_native_session(harnctl_obj, native_res):
    assert harnctl_obj["model"] == (native_res.get("models") or {}).get("currentModelId")
    assert harnctl_obj["mode"] == (native_res.get("modes") or {}).get("currentModeId")
    assert harnctl_obj["models"] == native_res.get("models")
    assert harnctl_obj["modes"] == native_res.get("modes")
    assert harnctl_obj["config_options"] == native_res.get("configOptions")
    assert harnctl_obj["meta"] == native_res.get("_meta")
    known = {"sessionId", "models", "modes", "configOptions", "_meta"}
    expected_extra = {k: v for k, v in native_res.items() if k not in known} or None
    assert harnctl_obj["extra"] == expected_extra


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
setup_cli = [binary, "antigravity"]

proj_skill = f"proj-skill-{uuid.uuid4().hex[:8]}"
other_skill = f"other-skill-{uuid.uuid4().hex[:8]}"

with tempfile.TemporaryDirectory() as work, _EchoGeminiServer() as srv:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    for target_dir, skill in ((project, proj_skill), (other, other_skill)):
        sdir = target_dir / ".agents" / "skills" / skill
        sdir.mkdir(parents=True)
        (sdir / "SKILL.md").write_text(f"---\nname: {skill}\ndescription: Loopback skill {skill}.\n---\n", encoding="utf-8")

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp),
        "BROWSER": "/usr/bin/false",
        "GEMINI_API_KEY": "dummy-test-key",
        "GOOGLE_GEMINI_BASE_URL": srv.url,
        "GEMINI_API_BASE_URL": srv.url,
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
    }
    _init_dummy_auth(env, home)

    def run(cmd, *args, expect_ok=True):
        res = subprocess.run(
            [*cmd, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=45,
        )
        if not expect_ok:
            assert res.returncode != 0 and not res.stdout, (args, res)
            return res.stderr
        assert res.returncode == 0, (args, res.stderr)
        return json.loads(res.stdout)["result"]

    # Native oracle: session/new + available_commands_update in project
    oracle = _open_native(env, project)
    try:
        native_new, native_new_updates = _rpc_call(oracle, 2, "session/new", {"cwd": str(project), "mcpServers": []})
    finally:
        _close_native(oracle)
    native_new_cmds_note = next(
        u for u in reversed(native_new_updates)
        if u.get("sessionId") == native_new["sessionId"]
        and u.get("update", {}).get("sessionUpdate") == "available_commands_update"
    )
    native_new_cmds = native_new_cmds_note["update"]["availableCommands"]

    # 1. acp.session.new parity with native oracle
    h_new = run(cli, "acp", "session", "new", "--project", project)
    assert h_new["session_id"] and h_new["session_id"] != native_new["sessionId"]
    assert h_new["project"] == str(project)
    _assert_matches_native_session(h_new, native_new)

    # 2. acp.session.available-commands (session/new) parity with native oracle
    h_cmds_new = run(cli, "acp", "session", "commands", "--project", project)
    assert h_cmds_new["session_id"] == h_cmds_new["echoed_session_id"]
    assert h_cmds_new["project"] == str(project)
    assert h_cmds_new["source"] == "session/new"
    _assert_matches_native_session(h_cmds_new, native_new)
    assert h_cmds_new["commands"] == native_new_cmds
    assert h_cmds_new["commands_meta"] == native_new_cmds_note["update"].get("_meta")
    assert h_cmds_new["notification_meta"] == native_new_cmds_note.get("_meta")
    names_new = [c["name"] for c in h_cmds_new["commands"]]
    assert proj_skill in names_new and other_skill not in names_new

    # Seed a persisted session via setup_cli (no trace credit)
    seeded = run(setup_cli, "acp", "turn", "start", "--project", project, "--text", "SEED_TURN")
    assert seeded["resume"] is None
    sid = seeded["session_id"]

    # Native oracle: session/resume + available_commands_update + session/fork for persisted sid
    oracle2 = _open_native(env, project)
    try:
        native_res, native_res_updates = _rpc_call(
            oracle2, 2, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []}
        )
        native_fork, _ = _rpc_call(
            oracle2, 3, "session/fork", {"sessionId": sid, "cwd": str(project), "mcpServers": []}
        )
    finally:
        _close_native(oracle2)
    native_res_cmds_note = next(
        u for u in reversed(native_res_updates)
        if u.get("sessionId") == sid
        and u.get("update", {}).get("sessionUpdate") == "available_commands_update"
    )
    native_res_cmds = native_res_cmds_note["update"]["availableCommands"]

    # 3. acp.session.available-commands --session (session/resume) parity
    h_cmds_res = run(cli, "acp", "session", "commands", "--project", project, "--session", sid)
    assert h_cmds_res["session_id"] == sid
    assert h_cmds_res["echoed_session_id"] == native_res.get("sessionId")
    assert h_cmds_res["project"] == str(project)
    assert h_cmds_res["source"] == "session/resume"
    _assert_matches_native_session(h_cmds_res, native_res)
    assert h_cmds_res["commands"] == native_res_cmds
    assert h_cmds_res["commands_meta"] == native_res_cmds_note["update"].get("_meta")
    assert h_cmds_res["notification_meta"] == native_res_cmds_note.get("_meta")

    # 4. acp.session.fork parity
    h_fork = run(cli, "acp", "session", "fork", "--project", project, "--session", sid)
    assert h_fork["session_id"] and h_fork["session_id"] not in {sid, native_fork["sessionId"]}
    assert h_fork["parent_id"] == sid
    assert h_fork["project"] == str(project)
    _assert_matches_native_session(h_fork, native_fork)

    # 5. acp.session.resume via acp turn start --session (with explicit override to verify pre-override state)
    h_resumed_turn = run(
        cli,
        "acp", "turn", "start", "--project", project, "--session", sid,
        "--model", "gemini-4-hydrogen", "--effort", "low", "--text", "FOLLOWUP_TURN",
    )
    assert h_resumed_turn["session_id"] == sid
    assert h_resumed_turn["settings"] == {"model": "gemini-4-hydrogen", "thought_level": "low"}
    resume_obj = h_resumed_turn["resume"]
    assert resume_obj is not None
    assert resume_obj["session_id"] == sid
    assert resume_obj["echoed_session_id"] == native_res.get("sessionId")
    assert resume_obj["project"] == str(project)
    _assert_matches_native_session(resume_obj, native_res)

    # 6. acp.session.model, acp.session.set-model, acp.session.mode parity against native oracle
    oracle_model = _open_native(env, project)
    try:
        _rpc_call(oracle_model, 2, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []})
        native_set_cfg, _ = _rpc_call(
            oracle_model, 3, "session/set_config_option",
            {"sessionId": sid, "configId": "model", "value": "gemini-4-hydrogen"},
        )
        native_after_model, _ = _rpc_call(
            oracle_model, 4, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []}
        )
    finally:
        _close_native(oracle_model)

    model_ids = [m["modelId"] for m in native_after_model["models"]["availableModels"]]
    next_model_id = next((mid for mid in model_ids if mid != native_res["models"]["currentModelId"]), model_ids[0])
    oracle_set_model = _open_native(env, project)
    try:
        _rpc_call(oracle_set_model, 2, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []})
        native_set_model, _ = _rpc_call(
            oracle_set_model, 3, "session/set_model", {"sessionId": sid, "modelId": next_model_id}
        )
        native_after_set_model, _ = _rpc_call(
            oracle_set_model, 4, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []}
        )
    finally:
        _close_native(oracle_set_model)

    current_mode = native_res["modes"]["currentModeId"]
    next_mode = next(m["id"] for m in native_res["modes"]["availableModes"] if m["id"] != current_mode)
    oracle_mode = _open_native(env, project)
    try:
        _rpc_call(oracle_mode, 2, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []})
        native_set_mode, _ = _rpc_call(
            oracle_mode, 3, "session/set_mode", {"sessionId": sid, "modeId": next_mode}
        )
        native_after_mode, _ = _rpc_call(
            oracle_mode, 4, "session/resume", {"sessionId": sid, "cwd": str(project), "mcpServers": []}
        )
    finally:
        _close_native(oracle_mode)

    h_model = run(cli, "acp", "session", "model", "--project", project, "--session", sid, "--model", "gemini-4-hydrogen")
    assert h_model["session_id"] == sid and h_model["model"] == "gemini-4-hydrogen"
    assert h_model["method"] == "session/set_config_option" and h_model["verified"] is True
    assert h_model["thought_level"] is not None
    assert h_model["config_options"] == (native_after_model.get("configOptions") or native_set_cfg.get("configOptions"))
    assert h_model["models"] == native_after_model.get("models")
    assert h_model["modes"] == native_after_model.get("modes")
    assert h_model["meta"] == native_set_cfg.get("_meta")
    assert h_model["readback_meta"] == native_after_model.get("_meta")

    h_set_model = run(cli, "acp", "session", "set-model", "--project", project, "--session", sid, "--model", next_model_id)
    assert h_set_model["session_id"] == sid and h_set_model["model"] == next_model_id
    assert h_set_model["method"] == "session/set_model" and h_set_model["verified"] is True
    assert h_set_model["models"] == native_after_set_model.get("models")
    assert h_set_model["modes"] == native_after_set_model.get("modes")
    assert h_set_model["config_options"] == native_after_set_model.get("configOptions")
    assert h_set_model["meta"] == native_set_model.get("_meta")
    assert h_set_model["readback_meta"] == native_after_set_model.get("_meta")

    h_mode = run(cli, "acp", "session", "mode", "--project", project, "--session", sid, "--expect", current_mode, "--mode", next_mode)
    assert h_mode["session_id"] == sid and h_mode["mode"] == next_mode
    assert h_mode["modes"] == native_after_mode.get("modes")
    assert h_mode["models"] == native_after_mode.get("models")
    assert h_mode["config_options"] == native_after_mode.get("configOptions")
    assert h_mode["meta"] == native_set_mode.get("_meta")
    assert h_mode["readback_meta"] == native_after_mode.get("_meta")

    # 7. Negative scoping checks fail closed
    for bad in (
        ["acp", "session", "fork", "--project", other, "--session", sid],
        ["acp", "session", "commands", "--project", other, "--session", sid],
        ["acp", "turn", "start", "--project", other, "--session", sid, "--text", "NO"],
        ["acp", "session", "commands", "--project", project, "--session", "00000000-0000-4000-8000-000000000000"],
        ["acp", "session", "commands", "--project", project, "--parent", sid, "--session", sid],
    ):
        run(cli, *bad, expect_ok=False)

print("Verified real AGY session new, fork, resume, and available-commands fidelity in isolated loopback.")
