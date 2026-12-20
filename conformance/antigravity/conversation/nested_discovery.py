"""Loopback conformance for nested subagent discovery and child/grandchild metadata/activity reads."""

MEMBERS = ["subagents.list", "session.activity"]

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


class NestedSubagentServer:
    def __init__(self):
        self._server = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                contents = body.get("contents", [])
                serialized = json.dumps(contents)
                has_fr = any(any("functionResponse" in p for p in c.get("parts", [])) for c in contents)
                if "flash-lite" in self.path:
                    parts = [{"text": "title"}]
                elif "GC_TASK_SECRET" in serialized and "CHILD_TASK_SECRET" not in serialized:
                    parts = [{"text": "GC_SECRET_REPLY"}]
                elif "CHILD_TASK_SECRET" in serialized and "PARENT_TASK_SECRET" not in serialized:
                    if not has_fr:
                        parts = [{
                            "functionCall": {
                                "name": "invoke_subagent",
                                "args": {
                                    "TypeName": "self",
                                    "Role": "Nested Grandchild",
                                    "Prompt": "GC_TASK_SECRET",
                                    "Workspace": "inherit",
                                },
                            }
                        }]
                    else:
                        parts = [{"text": "CHILD_SECRET_REPLY"}]
                elif "PARENT_TASK_SECRET" in serialized and not has_fr:
                    parts = [{
                        "functionCall": {
                            "name": "invoke_subagent",
                            "args": {
                                "TypeName": "self",
                                "Role": "Direct Child",
                                "Prompt": "CHILD_TASK_SECRET",
                                "Workspace": "inherit",
                            },
                        }
                    }]
                else:
                    parts = [{"text": "PARENT_SECRET_REPLY"}]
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

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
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


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, NestedSubagentServer() as srv:
    root = Path(work).resolve()
    home, tmp, project = root / "home", root / "tmp", root / "project"
    for d in (home, tmp, project):
        d.mkdir()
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

    events_log = root / "events.jsonl"
    hook = root / "hook_logger.py"
    hook.write_text(
        f"""#!/usr/bin/env python3
import json, pathlib, sys
event = json.load(sys.stdin)
with pathlib.Path({json.dumps(str(events_log))}).open("a") as f:
    f.write(json.dumps(event) + "\\n")
print("{{}}")
"""
    )
    hook.chmod(0o700)
    subprocess.run(
        [
            *setup_cli, "hook-config", "create", "--project", project,
            "--session-start", hook, "--pre-invocation", hook, "--post-invocation", hook, "--stop", hook,
        ],
        env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=15,
    )
    turn = subprocess.run(
        [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "PARENT_TASK_SECRET"],
        env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=45,
    )
    parent_id = json.loads(turn.stdout)["result"]["session_id"]
    brain = home / ".gemini" / "antigravity-cli" / "brain"

    def run(cmd, *args, data=None, expect_ok=True):
        res = subprocess.run(
            [*cmd, *args],
            input=data,
            env=env,
            cwd=root,
            capture_output=True,
            text=True,
            timeout=15,
        )
        if not expect_ok:
            assert res.returncode != 0 and not res.stdout, (args, res)
            return
        assert res.returncode == 0, (args, res.stderr)
        for secret in ("PARENT_TASK_SECRET", "CHILD_TASK_SECRET", "GC_TASK_SECRET",
                       "PARENT_SECRET_REPLY", "CHILD_SECRET_REPLY", "GC_SECRET_REPLY",
                       "lastUserInput", "transcriptPath"):
            assert secret not in res.stdout, f"leaked {secret} in {args}"
        return res.stdout

    def assert_subagents_match_native(parent: str, listing: dict) -> None:
        assert listing["parent"] == parent
        sub_dir = brain / parent / ".system_generated" / "subagents"
        native_files = sorted(sub_dir.glob("*.json")) if sub_dir.is_dir() else []
        assert len(listing["children"]) == len(native_files), (listing, native_files)
        for item, path in zip(listing["children"], native_files):
            raw = json.loads(path.read_text(encoding="utf-8"))
            assert item["id"] == raw["conversationId"] == path.stem
            assert item["registry_state"] == raw["state"]
            assert item["spawn_step"] == raw.get("spawnStepIndex")
            raw_desc = raw.get("subagentDescriptor")
            expected_desc = (
                {"type_name": raw_desc.get("typeName"), "role": raw_desc.get("role")}
                if raw_desc is not None else None
            )
            assert item["descriptor"] == expected_desc, (item, raw)
            assert item["workspace_uris"] == raw.get("workspaceUris"), (item, raw)
            assert item["omitted_fields"] == [], item

    # 1. Nested 1-hop subagents.list discovery: parent -> child -> grandchild, verified vs native descriptors.
    p_list = json.loads(run(cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id))["result"]
    assert_subagents_match_native(parent_id, p_list)
    assert len(p_list["children"]) == 1, p_list
    child_id = p_list["children"][0]["id"]
    assert p_list["children"][0]["registry_state"].startswith("SUBAGENT_STATE_")
    assert p_list["children"][0]["descriptor"] == {"type_name": "self", "role": "Direct Child"}

    c_list = json.loads(run(cli, "conversation", "subagent", "list", "--brain", brain, "--parent", child_id))["result"]
    assert_subagents_match_native(child_id, c_list)
    assert len(c_list["children"]) == 1, c_list
    gc_id = c_list["children"][0]["id"]
    assert gc_id not in {parent_id, child_id}
    assert c_list["children"][0]["descriptor"] == {"type_name": "self", "role": "Nested Grandchild"}

    gc_list = json.loads(run(cli, "conversation", "subagent", "list", "--brain", brain, "--parent", gc_id))["result"]
    assert_subagents_match_native(gc_id, gc_list)
    assert gc_list["children"] == []

    # Negative subagents.list checks: missing parent, invalid UUID, symlinked descriptor.
    run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", str(uuid.uuid4()), expect_ok=False)
    run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", "../" + parent_id, expect_ok=False)
    sym_id = str(uuid.uuid4())
    sym_path = brain / gc_id / ".system_generated" / "subagents" / f"{sym_id}.json"
    sym_path.parent.mkdir(parents=True, exist_ok=True)
    sym_path.symlink_to(brain / parent_id / ".system_generated" / "subagents" / f"{child_id}.json")
    run(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", gc_id, expect_ok=False)
    sym_path.unlink()

    # 2. subagents.activity enforces 1-hop parentage and explicit tail clipping.
    c_act = json.loads(run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", parent_id, "--child", child_id))["result"]
    assert c_act["parent"] == parent_id and c_act["child"] == child_id and c_act["steps"]
    assert c_act["total_steps"] >= len(c_act["steps"]) and c_act["truncated"] is (c_act["total_steps"] > len(c_act["steps"]))
    c_clip = json.loads(run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", parent_id, "--child", child_id, "--limit", "1"))["result"]
    assert c_clip["limit"] == 1 and c_clip["truncated"] is True and c_clip["truncation_reason"] == "tail_limit"
    assert c_clip["omitted_steps"] == c_clip["total_steps"] - 1
    gc_act = json.loads(run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", child_id, "--child", gc_id))["result"]
    assert gc_act["parent"] == child_id and gc_act["child"] == gc_id and gc_act["steps"]
    run(setup_cli, "conversation", "subagent", "activity", "--brain", brain, "--parent", parent_id, "--child", gc_id, expect_ok=False)

    # 3. session.activity and session.metadata read parent, child, and grandchild without message text.
    for sid in (parent_id, child_id, gc_id):
        act = json.loads(run(cli, "conversation", "activity", "--brain", brain, "--session", sid))["result"]
        meta = json.loads(run(setup_cli, "conversation", "metadata", "--brain", brain, "--session", sid))["result"]
        assert act["session"] == meta["session"] == sid
        assert act["limit"] == 20 and act["total_steps"] == meta["step_count"]
        assert act["omitted_steps"] == max(0, meta["step_count"] - 20)
        assert act["truncated"] is (meta["step_count"] > 20)
        assert meta["step_count"] >= len(act["steps"]) >= 2
        assert meta["last_step"] == act["steps"][-1]
        assert meta["last_step"]["type"] == "PLANNER_RESPONSE" and meta["last_step"]["status"] == "DONE"
        raw_steps = [json.loads(line) for line in (brain / sid / ".system_generated/logs/transcript.jsonl").read_text().splitlines() if line.strip()]
        for got, raw in zip(act["steps"], raw_steps[-20:]):
            assert got["step"] == raw["step_index"]
            assert got["input_tokens"] == raw.get("input_tokens")
            assert got["output_tokens"] == raw.get("output_tokens")
            assert got["cache_read_tokens"] == raw.get("cache_read_tokens")
            assert got["truncated_fields"] == (raw.get("truncated_fields") or [])
            raw_calls = raw.get("tool_calls") or []
            assert [tc["name"] for tc in got["tool_calls"]] == [tc["name"] for tc in raw_calls]
            if "content" in raw:
                assert "content" in got["omitted_fields"]
    p_clip = json.loads(run(cli, "conversation", "activity", "--brain", brain, "--session", parent_id, "--limit", "1"))["result"]
    assert p_clip["limit"] == 1 and p_clip["truncated"] is True and p_clip["truncation_reason"] == "tail_limit"
    assert p_clip["omitted_steps"] == p_clip["total_steps"] - 1

    # 4. hooks.subagents.events filters both child and grandchild by rootConversationId.
    raw_lines = [line for line in events_log.read_text().splitlines() if line.strip()]
    foreign = json.dumps({"rootConversationId": str(uuid.uuid4()), "conversationId": str(uuid.uuid4()), "hookEventName": "Stop", "fullyIdle": True})
    ev_out = run(setup_cli, "hooks", "subagent", "events", "--root", parent_id, data=foreign + "\n" + "\n".join(raw_lines) + "\n")
    ev_rows = [json.loads(line)["result"] for line in ev_out.splitlines() if line.strip()]
    assert {r["child"] for r in ev_rows} == {child_id, gc_id}, ev_rows
    assert all(r["root"] == parent_id for r in ev_rows)

print("AGY nested discovery, 1-hop subagent boundaries, metadata/activity and tree hook events passed.")
