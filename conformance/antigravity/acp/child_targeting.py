"""Loopback conformance for verified ACP child targeting (load, resume, prompt, fork) and history isolation."""

MEMBERS = ["acp.session.load", "acp.session.resume", "acp.turn.prompt", "acp.session.fork"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ALL_MARKERS = [
    "PARENT_ONLY_USER_M1",
    "PARENT_ONLY_MODEL_M2",
    "SPAWN_CHILD_M3",
    "CHILD_PROMPT_M4",
    "CHILD_ONLY_FILE_M5",
    "CHILD_ONLY_REPLY_M6",
    "PARENT_FINAL_M7",
    "GRANDCHILD_PROMPT_M8",
    "GRANDCHILD_ONLY_FILE_M9",
    "GRANDCHILD_ONLY_REPLY_M10",
    "PROBE_FORK_PROMPT",
    "PROBE_FRESH_RESUME_PROMPT",
    "PROBE_GC_FORK_PROMPT",
    "PROBE_PARENT_PROMPT",
    "CHILD_SECRET_THOUGHT_M11",
    "LIVE_PARENT_SPAWN_M12",
    "LIVE_CHILD_TASK_M13",
    "LIVE_CHILD_THOUGHT_M14",
    "LIVE_CHILD_STEP_1_M15",
    "LIVE_CHILD_FILE_M16",
    "LIVE_CHILD_FINAL_M17",
    "LIVE_PARENT_FINAL_M18",
    "PROBE_LIVE_PRE_FORK_PROMPT",
    "PROBE_LIVE_FORK_PROMPT",
    "PROBE_LIVE_PARENT_PROMPT",
    "PROBE_LIVE_RESUME_NO_LOAD",
    "PROBE_LIVE_LOAD_SESSION",
]


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class ScriptedGeminiServer:
    def __init__(self, child_secret_path: Path, gc_secret_path: Path, live_secret_path: Path):
        self.child_secret_path = child_secret_path
        self.gc_secret_path = gc_secret_path
        self.live_secret_path = live_secret_path
        self.hold_child_fr: int | None = None
        self.fr0_entered = threading.Event()
        self.fr0_release = threading.Event()
        self.fr1_entered = threading.Event()
        self.fr1_release = threading.Event()
        self.requests: list[tuple[str, dict]] = []
        self._lock = threading.Lock()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                with outer._lock:
                    outer.requests.append((self.path, body))
                parts = outer._reply_parts(self.path, body)
                chunk = {
                    "candidates": [
                        {"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}
                    ],
                    "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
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

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "title"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        last_text = json.dumps(contents[-1]) if contents else ""
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)

        for tag, ack in (
            ("PROBE_FORK_PROMPT", "FORK_PROBE_ACK"),
            ("PROBE_FRESH_RESUME_PROMPT", "RESUME_PROBE_ACK"),
            ("PROBE_GC_FORK_PROMPT", "GC_FORK_PROBE_ACK"),
            ("PROBE_PARENT_PROMPT", "PARENT_PROBE_ACK"),
            ("PROBE_LIVE_PRE_FORK_PROMPT", "LIVE_PRE_FORK_PROBE_ACK"),
            ("PROBE_LIVE_FORK_PROMPT", "LIVE_FORK_PROBE_ACK"),
            ("PROBE_LIVE_PARENT_PROMPT", "LIVE_PARENT_PROBE_ACK"),
        ):
            if tag in serialized:
                return [{"text": ack}]

        if "LIVE_CHILD_TASK_M13" in serialized and "LIVE_PARENT_SPAWN_M12" not in serialized:
            if fr_count == 0:
                if self.hold_child_fr == 0:
                    self.fr0_entered.set()
                    self.fr0_release.wait(timeout=30)
                return [
                    {"thought": True, "text": "LIVE_CHILD_THOUGHT_M14"},
                    {"text": "LIVE_CHILD_STEP_1_M15 "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.live_secret_path)}}},
                ]
            if self.hold_child_fr == 1:
                self.fr1_entered.set()
                self.fr1_release.wait(timeout=30)
            return [{"text": "LIVE_CHILD_FINAL_M17"}]

        if "LIVE_PARENT_SPAWN_M12" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Live Held Child",
                            "Prompt": "LIVE_CHILD_TASK_M13",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "LIVE_PARENT_FINAL_M18"}]

        if "OTHER_CHILD_PROMPT" in serialized and "invoke_subagent" not in serialized:
            return [{"text": "OTHER_CHILD_OK"}]
        if "OTHER_SPAWN_M1" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "research",
                            "Role": "Other Project Child",
                            "Prompt": "OTHER_CHILD_PROMPT",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "OTHER_PARENT_OK"}]

        if "LARGE_REPLAY_280" in serialized:
            if fr_count < 135:
                return [
                    {"text": "R "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.child_secret_path)}}},
                ]
            return [{"text": "LARGE_REPLAY_DONE"}]

        if "GRANDCHILD_PROMPT_M8" in serialized and "CHILD_PROMPT_M4" not in serialized:
            if fr_count == 0:
                return [{"functionCall": {"name": "read_file", "args": {"Path": str(self.gc_secret_path)}}}]
            return [{"text": "GRANDCHILD_ONLY_REPLY_M10"}]

        if "CHILD_PROMPT_M4" in serialized and "SPAWN_CHILD_M3" not in serialized:
            if fr_count == 0:
                return [
                    {"thought": True, "text": "CHILD_SECRET_THOUGHT_M11"},
                    {"text": "CHILD_STEP_1 "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.child_secret_path)}}},
                ]
            if fr_count == 1:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Nested Grandchild",
                            "Prompt": "GRANDCHILD_PROMPT_M8",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "CHILD_ONLY_REPLY_M6"}]

        if "SPAWN_CHILD_M3" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Direct Child",
                            "Prompt": "CHILD_PROMPT_M4",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "PARENT_FINAL_M7"}]
        if "PARENT_ONLY_USER_M1" in serialized:
            return [{"text": "PARENT_ONLY_MODEL_M2"}]
        return [{"text": "DEFAULT_OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def snapshot_len(self) -> int:
        with self._lock:
            return len(self.requests)

    def main_since(self, idx: int) -> list[dict]:
        with self._lock:
            return [body for path, body in self.requests[idx:] if "flash-lite" not in path]

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.fr0_release.set()
        self.fr1_release.set()
        self._server.shutdown()
        self._server.server_close()


def init_dummy_auth(env: dict[str, str], home: Path) -> None:
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                assert proc.stdin is not None and proc.stdout is not None
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if line and json.loads(line).get("id") == req_id:
                            break
                else:
                    raise TimeoutError(f"agy acp {method} timed out")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


def markers_in(obj) -> list[str]:
    text = obj if isinstance(obj, str) else json.dumps(obj)
    return [m for m in ALL_MARKERS if m in text]


def raw_acp_session_load(env: dict[str, str], project: Path, session_id: str) -> tuple[dict, list[dict]]:
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd="/var/empty",
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            assert proc.stdin is not None and proc.stdout is not None
            notes: list[dict] = []
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "session/load", {"sessionId": session_id, "cwd": str(project), "mcpServers": []}),
            ):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                proc.stdin.flush()
                deadline = time.monotonic() + 25
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if not line:
                            break
                        msg = json.loads(line)
                        if msg.get("id") == req_id:
                            if req_id == 2:
                                return msg["result"], notes
                            break
                        if req_id == 2:
                            notes.append(msg)
                else:
                    raise TimeoutError(f"raw agy acp {method} timed out")
            raise RuntimeError("raw agy acp session/load ended without response")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


def dir_snapshot(path: Path) -> dict[str, bytes]:
    return {
        str(p.relative_to(path)): p.read_bytes()
        for p in sorted(path.rglob("*"))
        if p.is_file() and not p.is_symlink()
    }


def assert_matches_native_load_oracle(loaded: dict, oracle_res: dict, oracle_notes: list[dict], *, session_id: str, parent_id: str | None, root_id: str | None) -> None:
    assert loaded["session_id"] == session_id
    assert loaded["parent_id"] == parent_id
    assert loaded["root_id"] == root_id
    assert loaded["response"] == oracle_res, (loaded["response"], oracle_res)
    assert loaded["updates"] == len(oracle_notes)
    replayed = loaded["replayed_updates"]
    assert len(replayed) == len(oracle_notes)
    protected_tool_keys = ("args", "content", "locations", "rawInput", "rawOutput", "title")
    for seq, (actual, raw_note) in enumerate(zip(replayed, oracle_notes)):
        raw_params = raw_note["params"]
        raw_update = raw_params["update"]
        kind = raw_update["sessionUpdate"]
        assert actual["seq"] == seq
        assert actual["session_id"] == session_id
        assert actual["session_update"] == kind
        assert actual["message_id"] == raw_update.get("messageId")
        assert actual["meta"] == raw_params.get("_meta"), (actual["meta"], raw_params.get("_meta"))
        if kind == "agent_thought_chunk":
            assert actual["redacted"] is True
            assert actual["redacted_reason"] == "hidden_reasoning"
            assert "content" in actual["redacted_fields"]
            assert actual["update"]["content"]["redacted"] is True
        elif kind in ("tool_call", "tool_call_update"):
            expected_redacted = sorted(k for k in protected_tool_keys if k in raw_update)
            assert actual["redacted"] is bool(expected_redacted)
            assert actual["redacted_fields"] == expected_redacted
            for k in expected_redacted:
                assert k not in actual["update"]
            assert actual["update"]["toolCallId"] == raw_update["toolCallId"]
        else:
            assert actual["redacted"] is False
            assert actual["redacted_fields"] == []
            assert actual["update"] == raw_update


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    child_secret = project / "child_secret.txt"
    gc_secret = project / "gc_secret.txt"
    live_secret = project / "live_secret.txt"
    child_secret.write_text("CHILD_ONLY_FILE_M5\n", encoding="utf-8")
    gc_secret.write_text("GRANDCHILD_ONLY_FILE_M9\n", encoding="utf-8")
    live_secret.write_text("LIVE_CHILD_FILE_M16\n", encoding="utf-8")

    with ScriptedGeminiServer(child_secret, gc_secret, live_secret) as srv:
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
        init_dummy_auth(env, home)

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

        # Setup parent -> child -> grandchild in project, plus other_parent -> other_child in other.
        t1 = run(setup_cli, "acp", "turn", "start", "--project", project, "--text", "PARENT_ONLY_USER_M1")
        parent_id = t1["session_id"]
        t2 = run(setup_cli, "acp", "turn", "start", "--project", project, "--session", parent_id, "--text", "SPAWN_CHILD_M3")
        assert "PARENT_FINAL_M7" in t2["text"], t2

        other_t = run(setup_cli, "acp", "turn", "start", "--project", other, "--text", "OTHER_SPAWN_M1")
        other_parent_id = other_t["session_id"]

        brain = home / ".gemini" / "antigravity-cli" / "brain"
        child_list = run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id)["children"]
        assert len(child_list) == 1, child_list
        child_id = child_list[0]["id"]

        gc_list = run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", child_id)["children"]
        assert len(gc_list) == 1, gc_list
        gc_id = gc_list[0]["id"]

        other_child_list = run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", other_parent_id)["children"]
        assert len(other_child_list) == 1, other_child_list
        other_child_id = other_child_list[0]["id"]

        # Nested discovery enforces 1-hop registry boundaries.
        run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", child_id, "--child", gc_id)
        run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", parent_id, "--child", gc_id, expect_ok=False)

        parent_tx = brain / parent_id / ".system_generated/logs/transcript.jsonl"
        child_tx = brain / child_id / ".system_generated/logs/transcript.jsonl"
        gc_tx = brain / gc_id / ".system_generated/logs/transcript.jsonl"
        child_tx_before = child_tx.read_text(encoding="utf-8")
        parent_tx_before = parent_tx.read_text(encoding="utf-8")
        gc_tx_before = gc_tx.read_text(encoding="utf-8")

        # 1. Fail-closed checks BEFORE any child load, disclosure, or mutation.
        brain_link = root / "brain_link"
        brain_link.symlink_to(brain)
        proj_link = root / "proj_link"
        proj_link.symlink_to(project)
        home_link = root / "home_link"
        home_link.symlink_to(home)
        target_child = ["--project", project, "--parent", parent_id, "--session", child_id]

        # Stale snapshot & different profile with matching IDs (same root parent_id in session/list).
        stale_brain = root / "stale_brain"
        shutil.copytree(brain, stale_brain)
        other_home = root / "other_home"
        other_home.mkdir()
        other_env = dict(env, HOME=str(other_home), XDG_CONFIG_HOME=str(other_home), XDG_CACHE_HOME=str(other_home))
        init_dummy_auth(other_env, other_home)
        other_brain = other_home / ".gemini" / "antigravity-cli" / "brain"
        other_brain.mkdir(parents=True, exist_ok=True)
        # Seed matching parent_id in other_home's session store for `project`, while child_id in other_home
        # is absent first, then belongs to `other` workspace, then belongs to `other_parent_id`.
        shutil.copytree(brain / parent_id, other_brain / parent_id)
        for sub_file in (other_brain / parent_id / ".system_generated/subagents").glob("*.json"):
            sub_file.unlink()
        conv_pb = home / ".gemini" / "antigravity-cli" / "conversations" / f"{parent_id}.pb"
        if conv_pb.exists():
            other_convs = other_home / ".gemini" / "antigravity-cli" / "conversations"
            other_convs.mkdir(parents=True, exist_ok=True)
            shutil.copy2(conv_pb, other_convs / conv_pb.name)

        req_before = srv.snapshot_len()
        for bad_args in (
            ["acp", "session", "load", "--project", project, "--session", child_id],
            ["acp", "turn", "start", "--project", project, "--session", child_id, "--text", "NO_TARGET"],
            ["acp", "turn", "start", "--project", project, "--load-session", child_id, "--text", "NO_TARGET"],
            ["acp", "session", "fork", "--project", project, "--session", child_id],
            ["acp", "turn", "start", "--project", project, "--parent", parent_id, "--text", "NO_SESSION"],
            # Unsupported --brain overrides (active, symlinked, traversal, stale snapshot)
            ["acp", "session", "load", "--project", project, "--brain", brain, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", brain, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id],
            ["acp", "turn", "start", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id, "--text", "NO_BRAIN"],
            ["acp", "session", "fork", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", brain_link, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", str(brain / "../brain"), "--parent", parent_id, "--session", child_id],
            # Wrong project + parent
            ["acp", "session", "load", "--project", other, "--parent", parent_id, "--session", child_id],
            ["acp", "turn", "start", "--project", other, "--parent", parent_id, "--session", child_id, "--text", "WRONG_PROJ"],
            ["acp", "session", "fork", "--project", other, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--parent", other_parent_id, "--session", other_child_id],
            ["acp", "turn", "start", "--project", project, "--parent", other_parent_id, "--session", other_child_id, "--text", "WRONG_PROJ_PARENT"],
            ["acp", "session", "fork", "--project", project, "--parent", other_parent_id, "--session", other_child_id],
            # Parent mismatch / self-parent / symlinked project
            ["acp", "session", "load", "--project", project, "--parent", parent_id, "--session", gc_id],
            ["acp", "session", "load", "--project", project, "--parent", other_parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--parent", child_id, "--session", child_id],
            ["acp", "session", "load", "--project", proj_link, "--parent", parent_id, "--session", child_id],
            # Other commands are not loosened.
            ["acp", "session", "mode", "--project", project, "--session", child_id, "--expect", "default", "--mode", "plan"],
            ["acp", "session", "model", "--project", project, "--session", child_id, "--model", "gemini-4-hydrogen"],
            ["acp", "session", "set-model", "--project", project, "--session", child_id, "--model", "gemini-4-hydrogen-low"],
            ["acp", "turn", "events", "--project", project, "--session", child_id, "--text", "DISALLOWED"],
            ["acp", "turn", "stream", "--project", project, "--session", child_id, "--text", "DISALLOWED"],
            ["acp", "turn", "steer", "--project", project, "--session", child_id, "--text", "DISALLOWED", "--steer", "NO"],
        ):
            run(cli, *bad_args, expect_ok=False)

        # Different profile (other_home) with matching IDs and symlinked HOME fail closed.
        for bad_env, bad_args in (
            (other_env, ["acp", "session", "load", "--project", project, "--parent", parent_id, "--session", child_id]),
            (other_env, ["acp", "turn", "start", "--project", project, "--parent", parent_id, "--session", child_id, "--text", "OTHER_PROF"]),
            (other_env, ["acp", "session", "fork", "--project", project, "--parent", parent_id, "--session", child_id]),
            (other_env, ["acp", "session", "load", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id]),
            (dict(env, HOME=str(home_link)), ["acp", "session", "load", "--project", project, "--parent", parent_id, "--session", child_id]),
        ):
            res = subprocess.run([*cli, *bad_args], env=bad_env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
            assert res.returncode != 0 and not res.stdout, (bad_args, res)

        # Even if other_home has matching child_id under parent_id for `other` project, targeting `project` fails closed.
        shutil.copytree(brain / child_id, other_brain / child_id)
        (other_brain / parent_id / ".system_generated/subagents" / f"{child_id}.json").write_text(
            json.dumps({
                "conversationId": child_id,
                "state": "SUBAGENT_STATE_ALIVE",
                "spawnStepIndex": 1,
                "workspaceUris": [f"file://{other}"],
            }),
            encoding="utf-8",
        )
        res = subprocess.run(
            [*cli, "acp", "session", "load", "--project", project, "--parent", parent_id, "--session", child_id],
            env=other_env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20,
        )
        assert res.returncode != 0 and not res.stdout, res

        assert srv.snapshot_len() == req_before
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        # Ambiguous parent claim in brain fails closed.
        dup_reg = brain / other_parent_id / ".system_generated/subagents" / f"{child_id}.json"
        dup_reg.write_text((brain / parent_id / ".system_generated/subagents" / f"{child_id}.json").read_text())
        try:
            run(cli, "acp", "session", "load", *target_child, expect_ok=False)
        finally:
            dup_reg.unlink()

        # 2. Verified acp.session.load on completed child and grandchild (0 model requests, no parent leakage, exact native oracle parity).
        oracle_child_res, oracle_child_notes = raw_acp_session_load(env, project, child_id)
        assert any(n["params"]["update"]["sessionUpdate"] == "agent_thought_chunk" for n in oracle_child_notes), oracle_child_notes
        assert any(n["params"]["update"]["sessionUpdate"] == "tool_call" for n in oracle_child_notes), oracle_child_notes

        req_before = srv.snapshot_len()
        loaded_child = run(cli, "acp", "session", "load", *target_child)
        assert srv.snapshot_len() == req_before
        assert_matches_native_load_oracle(loaded_child, oracle_child_res, oracle_child_notes, session_id=child_id, parent_id=parent_id, root_id=parent_id)
        assert "CHILD_ONLY_REPLY_M6" in loaded_child["agent_text"]
        assert any(t["name"] == "read_file" and t["status"] == "completed" and t["redacted"] is True for t in loaded_child["tools"])
        assert set(markers_in(loaded_child)) <= {"CHILD_PROMPT_M4", "CHILD_ONLY_REPLY_M6"}, loaded_child
        assert "CHILD_SECRET_THOUGHT_M11" not in json.dumps(loaded_child)
        assert "CHILD_ONLY_FILE_M5" not in json.dumps(loaded_child)
        assert "child_secret.txt" not in json.dumps(loaded_child)

        target_gc = ["--project", project, "--parent", child_id, "--session", gc_id]
        oracle_gc_res, oracle_gc_notes = raw_acp_session_load(env, project, gc_id)
        loaded_gc = run(cli, "acp", "session", "load", *target_gc)
        assert_matches_native_load_oracle(loaded_gc, oracle_gc_res, oracle_gc_notes, session_id=gc_id, parent_id=child_id, root_id=parent_id)
        assert "GRANDCHILD_ONLY_REPLY_M10" in loaded_gc["agent_text"]
        assert set(markers_in(loaded_gc)) <= {"GRANDCHILD_PROMPT_M8", "GRANDCHILD_ONLY_REPLY_M10"}, loaded_gc
        assert "GRANDCHILD_ONLY_FILE_M9" not in json.dumps(loaded_gc)
        assert "gc_secret.txt" not in json.dumps(loaded_gc)

        # 2b. Real >256-update session/load replay succeeds with exact oracle parity, and --max-updates enforces explicit bounds.
        large_turn = run(setup_cli, "acp", "turn", "start", "--project", project, "--text", "LARGE_REPLAY_280")
        large_sid = large_turn["session_id"]
        oracle_large_res, oracle_large_notes = raw_acp_session_load(env, project, large_sid)
        assert len(oracle_large_notes) > 256, len(oracle_large_notes)
        loaded_large = run(cli, "acp", "session", "load", "--project", project, "--session", large_sid)
        assert_matches_native_load_oracle(loaded_large, oracle_large_res, oracle_large_notes, session_id=large_sid, parent_id=None, root_id=None)
        run(cli, "acp", "session", "load", "--project", project, "--session", large_sid, "--max-updates", "5", expect_ok=False)

        # 3. Verified independent acp.session.fork of completed child BEFORE mutating child via resume.
        forked = run(cli, "acp", "session", "fork", *target_child)
        fork_id = forked["session_id"]
        assert fork_id and fork_id not in {parent_id, child_id, gc_id}
        assert forked["parent_id"] == child_id
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        listed_ids = {s["id"] for s in run(setup_cli, "acp", "session", "list", "--project", project)["sessions"]}
        assert {parent_id, fork_id} <= listed_ids
        assert child_id not in listed_ids and gc_id not in listed_ids

        idx = srv.snapshot_len()
        fork_turn = run(cli, "acp", "turn", "start", "--project", project, "--session", fork_id, "--text", "PROBE_FORK_PROMPT")
        assert fork_turn["session_id"] == fork_id and fork_turn["stop_reason"] == "end_turn"
        assert "FORK_PROBE_ACK" in fork_turn["text"]
        fork_reqs = srv.main_since(idx)
        assert len(fork_reqs) == 1
        fork_markers = set(markers_in(fork_reqs[0].get("contents", [])))
        assert {"CHILD_PROMPT_M4", "CHILD_ONLY_FILE_M5", "CHILD_ONLY_REPLY_M6", "PROBE_FORK_PROMPT"} <= fork_markers, fork_markers
        assert not (fork_markers & {"PARENT_ONLY_USER_M1", "PARENT_ONLY_MODEL_M2", "SPAWN_CHILD_M3", "PARENT_FINAL_M7"}), fork_markers
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        # 4. Verified acp.session.resume + acp.turn.prompt on completed child retains child-only history.
        idx = srv.snapshot_len()
        resumed_child = run(cli, "acp", "turn", "start", *target_child, "--text", "PROBE_FRESH_RESUME_PROMPT")
        assert resumed_child["session_id"] == child_id and resumed_child["stop_reason"] == "end_turn"
        assert "RESUME_PROBE_ACK" in resumed_child["text"]
        resume_reqs = srv.main_since(idx)
        assert len(resume_reqs) == 1
        resume_markers = set(markers_in(resume_reqs[0].get("contents", [])))
        assert {"CHILD_PROMPT_M4", "CHILD_ONLY_FILE_M5", "CHILD_ONLY_REPLY_M6", "PROBE_FRESH_RESUME_PROMPT"} <= resume_markers
        assert not (resume_markers & {"PARENT_ONLY_USER_M1", "PARENT_ONLY_MODEL_M2", "SPAWN_CHILD_M3", "PARENT_FINAL_M7", "PROBE_FORK_PROMPT"})
        assert "PROBE_FRESH_RESUME_PROMPT" in child_tx.read_text(encoding="utf-8")
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before
        assert gc_tx.read_text(encoding="utf-8") == gc_tx_before

        # 5. Verified independent fork + follow-up on completed grandchild.
        gc_fork = run(cli, "acp", "session", "fork", *target_gc)
        gc_fork_id = gc_fork["session_id"]
        assert gc_fork_id and gc_fork_id not in {parent_id, child_id, gc_id, fork_id}
        assert gc_fork["parent_id"] == gc_id
        idx = srv.snapshot_len()
        gc_fork_turn = run(cli, "acp", "turn", "start", "--project", project, "--session", gc_fork_id, "--text", "PROBE_GC_FORK_PROMPT")
        assert "GC_FORK_PROBE_ACK" in gc_fork_turn["text"]
        gc_markers = set(markers_in(srv.main_since(idx)[0].get("contents", [])))
        assert {"GRANDCHILD_PROMPT_M8", "GRANDCHILD_ONLY_FILE_M9", "GRANDCHILD_ONLY_REPLY_M10", "PROBE_GC_FORK_PROMPT"} <= gc_markers
        assert not (gc_markers & {"PARENT_ONLY_USER_M1", "CHILD_ONLY_FILE_M5", "PROBE_FORK_PROMPT", "PROBE_FRESH_RESUME_PROMPT"})
        assert gc_tx.read_text(encoding="utf-8") == gc_tx_before

        # 6. Parent isolation check.
        idx = srv.snapshot_len()
        run(setup_cli, "acp", "turn", "start", "--project", project, "--session", parent_id, "--text", "PROBE_PARENT_PROMPT")
        parent_markers = set(markers_in(srv.main_since(idx)[0].get("contents", [])))
        assert {"PARENT_ONLY_USER_M1", "PARENT_ONLY_MODEL_M2", "SPAWN_CHILD_M3", "PARENT_FINAL_M7", "PROBE_PARENT_PROMPT"} <= parent_markers
        assert not (parent_markers & {"CHILD_ONLY_FILE_M5", "GRANDCHILD_ONLY_FILE_M9", "PROBE_FORK_PROMPT", "PROBE_FRESH_RESUME_PROMPT", "PROBE_GC_FORK_PROMPT"})

        # 7. Real running child snapshot load & fork via gated model requests (pre-PLANNER_RESPONSE and mid-turn).
        known_brain_dirs = {p.name for p in brain.iterdir() if p.is_dir()}
        srv.hold_child_fr = 0
        live_proc = subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "LIVE_PARENT_SPAWN_M12"],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        live_parent_id = None
        live_child_id = None
        fork_pre_id = None
        fork_live_id = None
        try:
            assert srv.fr0_entered.wait(timeout=20), "held child never entered fr0 model request"
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and live_child_id is None:
                for pdir in brain.iterdir():
                    if not pdir.is_dir() or pdir.name in known_brain_dirs:
                        continue
                    sub_dir = pdir / ".system_generated/subagents"
                    if sub_dir.exists():
                        files = list(sub_dir.glob("*.json"))
                        if files:
                            live_parent_id = pdir.name
                            live_child_id = files[0].stem
                            break
                time.sleep(0.05)
            assert live_parent_id and live_child_id, "running child descriptor not created"
            live_parent_tx = brain / live_parent_id / ".system_generated/logs/transcript.jsonl"
            live_child_tx = brain / live_child_id / ".system_generated/logs/transcript.jsonl"
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if live_child_tx.exists() and "LIVE_CHILD_TASK_M13" in live_child_tx.read_text(encoding="utf-8"):
                    break
                time.sleep(0.05)
            live_child_tx_fr0 = live_child_tx.read_text(encoding="utf-8")
            assert "LIVE_CHILD_TASK_M13" in live_child_tx_fr0
            assert "PLANNER_RESPONSE" not in live_child_tx_fr0
            live_child_snap0 = dir_snapshot(brain / live_child_id)
            live_parent_snap0 = dir_snapshot(brain / live_parent_id)
            live_target = ["--project", project, "--parent", live_parent_id, "--session", live_child_id]

            # 7a. Running child BEFORE any PLANNER_RESPONSE: snapshot load + independent fork + fail-closed resume/turn.
            oracle_pre_res, oracle_pre_notes = raw_acp_session_load(env, project, live_child_id)
            assert oracle_pre_notes == [], oracle_pre_notes
            req_before = srv.snapshot_len()
            loaded_pre = run(cli, "acp", "session", "load", *live_target)
            assert srv.snapshot_len() == req_before
            assert_matches_native_load_oracle(
                loaded_pre, oracle_pre_res, oracle_pre_notes,
                session_id=live_child_id, parent_id=live_parent_id, root_id=live_parent_id,
            )
            assert dir_snapshot(brain / live_child_id) == live_child_snap0
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap0

            fork_pre = run(cli, "acp", "session", "fork", *live_target)
            fork_pre_id = fork_pre["session_id"]
            assert fork_pre_id and fork_pre_id not in {parent_id, child_id, gc_id, live_parent_id, live_child_id}
            assert fork_pre["parent_id"] == live_child_id
            assert dir_snapshot(brain / live_child_id) == live_child_snap0
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap0

            idx = srv.snapshot_len()
            fork_pre_turn = run(cli, "acp", "turn", "start", "--project", project, "--session", fork_pre_id, "--text", "PROBE_LIVE_PRE_FORK_PROMPT")
            assert fork_pre_turn["session_id"] == fork_pre_id and fork_pre_turn["stop_reason"] == "end_turn"
            assert "LIVE_PRE_FORK_PROBE_ACK" in fork_pre_turn["text"]
            pre_fork_reqs = srv.main_since(idx)
            assert len(pre_fork_reqs) == 1
            pre_fork_markers = set(markers_in(pre_fork_reqs[0].get("contents", [])))
            assert {"LIVE_CHILD_TASK_M13", "PROBE_LIVE_PRE_FORK_PROMPT"} <= pre_fork_markers, pre_fork_markers
            assert not (pre_fork_markers & {"LIVE_PARENT_SPAWN_M12", "LIVE_PARENT_FINAL_M18", "PARENT_ONLY_USER_M1", "CHILD_PROMPT_M4"})
            assert dir_snapshot(brain / live_child_id) == live_child_snap0
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap0

            req_before = srv.snapshot_len()
            for bad_pre in (
                ["acp", "turn", "start", "--project", project, "--parent", live_parent_id, "--session", live_child_id, "--text", "PROBE_LIVE_RESUME_NO_LOAD"],
                ["acp", "turn", "start", "--project", project, "--parent", live_parent_id, "--load-session", live_child_id, "--text", "PROBE_LIVE_LOAD_SESSION"],
            ):
                run(cli, *bad_pre, expect_ok=False)
            assert srv.snapshot_len() == req_before
            assert dir_snapshot(brain / live_child_id) == live_child_snap0
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap0

            # 7b. Advance running child past thought + partial text + read_file tool call, hold before final PLANNER_RESPONSE.
            srv.hold_child_fr = 1
            srv.fr0_release.set()
            assert srv.fr1_entered.wait(timeout=20), "held child never entered fr1 model request"
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if "LIVE_CHILD_FILE_M16" in live_child_tx.read_text(encoding="utf-8"):
                    break
                time.sleep(0.05)
            live_tx_mid = live_child_tx.read_text(encoding="utf-8")
            assert "LIVE_CHILD_FILE_M16" in live_tx_mid
            last_mid_step = json.loads(live_tx_mid.splitlines()[-1])
            assert last_mid_step["type"] != "PLANNER_RESPONSE", last_mid_step
            live_child_snap1 = dir_snapshot(brain / live_child_id)
            live_parent_snap1 = dir_snapshot(brain / live_parent_id)

            oracle_live_res, oracle_live_notes = raw_acp_session_load(env, project, live_child_id)
            assert any(n["params"]["update"]["sessionUpdate"] == "agent_thought_chunk" for n in oracle_live_notes), oracle_live_notes
            assert any(n["params"]["update"]["sessionUpdate"] == "agent_message_chunk" for n in oracle_live_notes), oracle_live_notes
            assert any(n["params"]["update"]["sessionUpdate"] == "tool_call" for n in oracle_live_notes), oracle_live_notes

            req_before = srv.snapshot_len()
            loaded_live = run(cli, "acp", "session", "load", *live_target)
            assert srv.snapshot_len() == req_before
            assert_matches_native_load_oracle(
                loaded_live, oracle_live_res, oracle_live_notes,
                session_id=live_child_id, parent_id=live_parent_id, root_id=live_parent_id,
            )
            assert "LIVE_CHILD_STEP_1_M15" in loaded_live["agent_text"]
            assert any(t["name"] == "read_file" and t["redacted"] is True for t in loaded_live["tools"])
            assert set(markers_in(loaded_live)) <= {"LIVE_CHILD_TASK_M13", "LIVE_CHILD_STEP_1_M15"}, loaded_live
            assert "LIVE_CHILD_THOUGHT_M14" not in json.dumps(loaded_live)
            assert "LIVE_CHILD_FILE_M16" not in json.dumps(loaded_live)
            assert "live_secret.txt" not in json.dumps(loaded_live)
            assert dir_snapshot(brain / live_child_id) == live_child_snap1
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap1

            fork_live = run(cli, "acp", "session", "fork", *live_target)
            fork_live_id = fork_live["session_id"]
            assert fork_live_id and fork_live_id not in {parent_id, child_id, gc_id, live_parent_id, live_child_id, fork_pre_id}
            assert fork_live["parent_id"] == live_child_id
            assert dir_snapshot(brain / live_child_id) == live_child_snap1
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap1

            listed_ids = {s["id"] for s in run(setup_cli, "acp", "session", "list", "--project", project)["sessions"]}
            assert {live_parent_id, fork_pre_id, fork_live_id} <= listed_ids
            assert live_child_id not in listed_ids

            idx = srv.snapshot_len()
            fork_live_turn = run(cli, "acp", "turn", "start", "--project", project, "--session", fork_live_id, "--text", "PROBE_LIVE_FORK_PROMPT")
            assert fork_live_turn["session_id"] == fork_live_id and fork_live_turn["stop_reason"] == "end_turn"
            assert "LIVE_FORK_PROBE_ACK" in fork_live_turn["text"]
            live_fork_reqs = srv.main_since(idx)
            assert len(live_fork_reqs) == 1
            live_fork_markers = set(markers_in(live_fork_reqs[0].get("contents", [])))
            assert {"LIVE_CHILD_TASK_M13", "LIVE_CHILD_STEP_1_M15", "LIVE_CHILD_FILE_M16", "PROBE_LIVE_FORK_PROMPT"} <= live_fork_markers, live_fork_markers
            assert not (live_fork_markers & {
                "LIVE_PARENT_SPAWN_M12", "LIVE_PARENT_FINAL_M18", "LIVE_CHILD_FINAL_M17",
                "PARENT_ONLY_USER_M1", "CHILD_PROMPT_M4", "PROBE_LIVE_PRE_FORK_PROMPT",
            }), live_fork_markers
            assert dir_snapshot(brain / live_child_id) == live_child_snap1
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap1

            # 7c. While still running, resume/turn (incl --load-session), other ops, and bad parent/project/profile fail closed.
            req_before = srv.snapshot_len()
            for bad_live_args in (
                ["acp", "turn", "start", "--project", project, "--parent", live_parent_id, "--session", live_child_id, "--text", "PROBE_LIVE_RESUME_NO_LOAD"],
                ["acp", "turn", "start", "--project", project, "--parent", live_parent_id, "--load-session", live_child_id, "--text", "PROBE_LIVE_LOAD_SESSION"],
                ["acp", "turn", "start", "--project", project, "--session", live_child_id, "--text", "PROBE_LIVE_RESUME_NO_LOAD"],
                ["acp", "turn", "start", "--project", project, "--load-session", live_child_id, "--text", "PROBE_LIVE_LOAD_SESSION"],
                ["acp", "session", "mode", "--project", project, "--session", live_child_id, "--expect", "default", "--mode", "plan"],
                ["acp", "session", "model", "--project", project, "--session", live_child_id, "--model", "gemini-4-hydrogen"],
                ["acp", "session", "set-model", "--project", project, "--session", live_child_id, "--model", "gemini-4-hydrogen-low"],
                ["acp", "turn", "events", "--project", project, "--session", live_child_id, "--text", "DISALLOWED"],
                ["acp", "turn", "stream", "--project", project, "--session", live_child_id, "--text", "DISALLOWED"],
                ["acp", "turn", "steer", "--project", project, "--session", live_child_id, "--text", "DISALLOWED", "--steer", "NO"],
                ["acp", "session", "load", "--project", project, "--session", live_child_id],
                ["acp", "session", "fork", "--project", project, "--session", live_child_id],
                ["acp", "session", "load", "--project", project, "--parent", parent_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", project, "--parent", parent_id, "--session", live_child_id],
                ["acp", "session", "load", "--project", project, "--parent", live_child_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", project, "--parent", live_child_id, "--session", live_child_id],
                ["acp", "session", "load", "--project", other, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", other, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "load", "--project", proj_link, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", proj_link, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "load", "--project", project, "--brain", brain, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", project, "--brain", brain, "--parent", live_parent_id, "--session", live_child_id],
            ):
                run(cli, *bad_live_args, expect_ok=False)

            for bad_env, bad_args in (
                (other_env, ["acp", "session", "load", *live_target]),
                (other_env, ["acp", "session", "fork", *live_target]),
                (dict(env, HOME=str(home_link)), ["acp", "session", "load", *live_target]),
                (dict(env, HOME=str(home_link)), ["acp", "session", "fork", *live_target]),
            ):
                res = subprocess.run([*cli, *bad_args], env=bad_env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
                assert res.returncode != 0 and not res.stdout, (bad_args, res)

            dup_live_reg = brain / other_parent_id / ".system_generated/subagents" / f"{live_child_id}.json"
            dup_live_reg.write_text((brain / live_parent_id / ".system_generated/subagents" / f"{live_child_id}.json").read_text())
            try:
                run(cli, "acp", "session", "load", *live_target, expect_ok=False)
                run(cli, "acp", "session", "fork", *live_target, expect_ok=False)
            finally:
                dup_live_reg.unlink()

            assert srv.snapshot_len() == req_before
            assert dir_snapshot(brain / live_child_id) == live_child_snap1
            assert dir_snapshot(brain / live_parent_id) == live_parent_snap1
        finally:
            srv.hold_child_fr = None
            srv.fr0_release.set()
            srv.fr1_release.set()
            live_out, live_err = live_proc.communicate(timeout=45)
        assert live_proc.returncode == 0, (live_out, live_err)
        live_parent_res = json.loads(live_out)["result"]
        assert "LIVE_PARENT_FINAL_M18" in live_parent_res["text"], live_parent_res

        # 7d. After running child completes, verify source and parent remain completely isolated from snapshot/fork/rejected probes.
        live_child_tx_after = (brain / live_child_id / ".system_generated/logs/transcript.jsonl").read_text(encoding="utf-8")
        live_parent_tx_after = (brain / live_parent_id / ".system_generated/logs/transcript.jsonl").read_text(encoding="utf-8")
        assert "LIVE_CHILD_FINAL_M17" in live_child_tx_after
        assert not (set(markers_in(live_child_tx_after)) & {
            "PROBE_LIVE_PRE_FORK_PROMPT", "PROBE_LIVE_FORK_PROMPT",
            "PROBE_LIVE_RESUME_NO_LOAD", "PROBE_LIVE_LOAD_SESSION",
            "LIVE_PARENT_SPAWN_M12", "LIVE_PARENT_FINAL_M18",
        }), live_child_tx_after
        assert "LIVE_PARENT_FINAL_M18" in live_parent_tx_after
        assert not (set(markers_in(live_parent_tx_after)) & {
            "LIVE_CHILD_FILE_M16", "LIVE_CHILD_THOUGHT_M14",
            "PROBE_LIVE_PRE_FORK_PROMPT", "PROBE_LIVE_FORK_PROMPT",
            "PROBE_LIVE_RESUME_NO_LOAD", "PROBE_LIVE_LOAD_SESSION",
        }), live_parent_tx_after

        idx = srv.snapshot_len()
        live_parent_follow = run(setup_cli, "acp", "turn", "start", "--project", project, "--session", live_parent_id, "--text", "PROBE_LIVE_PARENT_PROMPT")
        assert "LIVE_PARENT_PROBE_ACK" in live_parent_follow["text"]
        lp_markers = set(markers_in(srv.main_since(idx)[0].get("contents", [])))
        assert {"LIVE_PARENT_SPAWN_M12", "LIVE_PARENT_FINAL_M18", "PROBE_LIVE_PARENT_PROMPT"} <= lp_markers, lp_markers
        assert not (lp_markers & {"LIVE_CHILD_FILE_M16", "LIVE_CHILD_THOUGHT_M14", "PROBE_LIVE_PRE_FORK_PROMPT", "PROBE_LIVE_FORK_PROMPT"}), lp_markers

print("AGY verified child/grandchild and running-child load, resume, prompt, fork and isolation passed.")
