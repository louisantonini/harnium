"""Loopback conformance for AGY subagent filesystem history (list, transcript_full, messages)."""

MEMBERS = ["subagents.list", "subagents.transcript", "subagents.messages"]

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


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class HistoryLoopbackServer:
    def __init__(self, big_file: Path, missing_file: Path, child_holder: dict):
        self.big_file = big_file
        self.missing_file = missing_file
        self.child_holder = child_holder
        self.child_entered = threading.Event()
        self.child_release = threading.Event()
        self.child_initial_done = threading.Event()
        self.sm_done = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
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

    def _find_child_id(self):
        return self.child_holder.get("child_id")

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "history-conformance"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)

        if "MARKER_PARENT_START" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Primary Worker",
                            "Prompt": "MARKER_CHILD_ASSIGN",
                            "Workspace": "inherit",
                        },
                    }
                }]
            if fr_count == 1:
                self.child_initial_done.wait(timeout=30)
                cid = self._find_child_id()
                assert cid
                return [{
                    "functionCall": {
                        "name": "send_message",
                        "args": {"Recipient": cid, "Message": "MARKER_SM_FOLLOWUP"},
                    }
                }]
            self.sm_done.wait(timeout=20)
            return [{"text": "MARKER_PARENT_FINAL"}]

        if "MARKER_GC_ASSIGN" in serialized and "MARKER_CHILD_ASSIGN" not in serialized:
            return [{"text": "MARKER_GC_REPLY"}]

        if "MARKER_DIRECT_USER" in serialized:
            return [{"thought": True, "text": "MARKER_SECRET_THOUGHT_3"}, {"text": "MARKER_CHILD_AFTER_USER"}]

        if "MARKER_SM_FOLLOWUP" in serialized:
            self.sm_done.set()
            return [{"thought": True, "text": "MARKER_SECRET_THOUGHT_2"}, {"text": "MARKER_CHILD_REPLY_2"}]

        if "MARKER_CHILD_ASSIGN" in serialized:
            if fr_count == 0:
                self.child_entered.set()
                self.child_release.wait(timeout=25)
                return [
                    {"thought": True, "text": "MARKER_SECRET_THOUGHT_1"},
                    {"text": "MARKER_CHILD_PROG_1"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.big_file)}}},
                ]
            if fr_count == 1:
                return [
                    {"text": "MARKER_CHILD_PROG_2"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.missing_file)}}},
                ]
            if fr_count == 2:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Nested Grandchild",
                            "Prompt": "MARKER_GC_ASSIGN",
                            "Workspace": "inherit",
                        },
                    }
                }]
            self.child_initial_done.set()
            return [{"text": "MARKER_CHILD_FINAL_1"}]

        return [{"text": "DEFAULT"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *args):
        self._server.shutdown()
        self._server.server_close()


def init_dummy_auth(env: dict[str, str], home: Path) -> None:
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

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other_project = root / "home", root / "tmp", root / "project", root / "other_project"
    for d in (home, tmp, project, other_project):
        d.mkdir()
    big_file = project / "big.txt"
    big_file.write_text("BIG_CONTENT_" + ("B" * 6500) + "\n", encoding="utf-8")
    missing_file = project / "missing.txt"
    brain = home / ".gemini" / "antigravity-cli" / "brain"

    with HistoryLoopbackServer(big_file, missing_file, {"brain": str(brain)}) as srv:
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

        def invoke(cmd, *args, fail=False, extra_forbidden=()):
            res = subprocess.run([*cmd, *args], env=env, cwd=root, stdin=subprocess.DEVNULL,
                                 capture_output=True, text=True, timeout=30)
            if fail:
                assert res.returncode != 0 and not res.stdout, (args, res)
                return None
            assert res.returncode == 0, (args, res.stderr)
            for forbidden in ("MARKER_SECRET_THOUGHT_1", "MARKER_SECRET_THOUGHT_2", "MARKER_SECRET_THOUGHT_3",
                              "MARKER_CTX_SECRET", "USER_SETTINGS_CHANGE", *extra_forbidden):
                assert forbidden not in res.stdout, f"leaked {forbidden} in {args}"
            return json.loads(res.stdout)["result"]

        # 1. Start parent turn and hold child mid-flight to verify running snapshot support.
        parent_proc = subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "MARKER_PARENT_START"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            assert srv.child_entered.wait(timeout=20)
            time.sleep(0.3)
            sessions = invoke(setup_cli, "acp", "session", "list", "--project", project)["sessions"]
            parent_id = sessions[0]["id"]
            listed_live = invoke(cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id)
            child_id = listed_live["children"][0]["id"]
            srv.child_holder["child_id"] = child_id

            inflight_t = invoke(cli, "conversation", "subagent", "transcript",
                                "--project", project, "--parent", parent_id, "--child", child_id)
            assert "lifecycle" not in inflight_t, inflight_t
            assert inflight_t["steps"][0]["record"]["type"] == "SYSTEM_MESSAGE"
            assert inflight_t["steps"][0]["redacted"] is False
            assert "MARKER_CHILD_ASSIGN" in inflight_t["steps"][0]["record"]["content"]

            inflight_m = invoke(cli, "conversation", "subagent", "messages",
                                "--project", project, "--parent", parent_id, "--child", child_id)
            assert inflight_m["total_messages"] == 1
            assert inflight_m["messages"][0]["record"]["content"] == "MARKER_CHILD_ASSIGN"
            assert inflight_m["messages"][0]["record"]["sourceMetadata"]["tool"]["toolCall"]["name"] == "invoke_subagent"
        finally:
            srv.child_release.set()
            stdout, stderr = parent_proc.communicate(timeout=45)
            assert parent_proc.returncode == 0, stderr

        # Wait until child transcript_full.jsonl records MARKER_CHILD_REPLY_2, then send direct USER_INPUT.
        tf_file = brain / child_id / ".system_generated/logs/transcript_full.jsonl"
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if tf_file.exists() and "MARKER_CHILD_REPLY_2" in tf_file.read_text(encoding="utf-8"):
                break
            time.sleep(0.05)
        else:
            raise AssertionError("child did not persist MARKER_CHILD_REPLY_2 in time")
        subprocess.run(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--parent", parent_id, "--session", child_id,
             "--context", (project / "ctx.txt").as_uri(), "MARKER_CTX_SECRET", "--text", "MARKER_DIRECT_USER"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=30,
        )

        # 2. Oracle comparison against native persisted files on disk.
        native_desc = json.loads((brain / parent_id / ".system_generated/subagents" / f"{child_id}.json").read_text())
        native_tf = [json.loads(l) for l in (brain / child_id / ".system_generated/logs/transcript_full.jsonl").read_text().splitlines() if l.strip()]
        native_read = json.loads((brain / child_id / ".system_generated/messages/read.json").read_text())
        native_msgs = []
        for mf in (brain / child_id / ".system_generated/messages").glob("*.json"):
            if mf.name != "read.json":
                native_msgs.append(json.loads(mf.read_text()))
        native_msgs.sort(key=lambda m: (m["timestamp"], m.get("sourceMetadata", {}).get("stepIndex", 0), m["id"]))

        # Verify subagents.list matches native descriptor fields.
        listed = invoke(cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id)
        entry, = listed["children"]
        assert entry["id"] == child_id
        assert entry["registry_state"] == native_desc["state"]
        assert entry["spawn_step"] == native_desc["spawnStepIndex"]
        assert entry["descriptor"] == {
            "type_name": native_desc["subagentDescriptor"]["typeName"],
            "role": native_desc["subagentDescriptor"]["role"],
        }
        assert entry["workspace_uris"] == native_desc["workspaceUris"]
        assert entry["omitted_fields"] == []

        # Verify subagents.transcript matches native transcript_full.jsonl chronology, multiplicity, and all fields.
        full_t = invoke(cli, "conversation", "subagent", "transcript",
                        "--project", project, "--parent", parent_id, "--child", child_id,
                        extra_forbidden=("MARKER_GC_REPLY",))
        assert full_t["root"] == parent_id and full_t["parent"] == parent_id and full_t["child"] == child_id
        assert full_t["ancestors"] == [parent_id]
        assert "lifecycle" not in full_t
        assert full_t["total_steps"] == full_t["scanned_steps"] == len(native_tf)
        assert full_t["truncated"] is False and full_t["truncation_reason"] is None
        for got, raw in zip(full_t["steps"], native_tf, strict=True):
            rec = got["record"]
            top_excluded = {f for f in got["excluded_fields"] if "." not in f and "[" not in f}
            assert set(raw.keys()) == set(rec.keys()) | top_excluded
            assert got["redacted"] is bool(got["excluded_fields"])
            assert set(got["excluded_fields"]) == set(got["exclusion_reasons"].keys())
            for k in ("step_index", "type", "status", "source", "created_at", "model",
                      "input_tokens", "output_tokens", "cache_read_tokens", "error", "truncated_fields"):
                if k in raw:
                    assert rec[k] == raw[k], (k, rec, raw)
                else:
                    assert k not in rec
            expected_thinking = raw.get("thinking") is not None
            assert ("thinking" in got["excluded_fields"]) is expected_thinking
            if expected_thinking:
                assert got["exclusion_reasons"]["thinking"] == "hidden_reasoning"
                assert "thinking" not in rec
            if raw["type"] in ("PLANNER_RESPONSE", "GENERIC"):
                for k, v in raw.items():
                    if k not in ("thinking", "thoughtSignature") and k not in top_excluded:
                        assert rec[k] == v, (k, rec, raw)

        # Distinct planner outputs preserved (not collapsed across tool boundaries or turns).
        planner_contents = [s["record"].get("content") for s in full_t["steps"] if s["record"]["type"] == "PLANNER_RESPONSE"]
        assert len(planner_contents) >= 4, planner_contents
        for marker in ("MARKER_CHILD_PROG_1", "MARKER_CHILD_PROG_2", "MARKER_CHILD_FINAL_1", "MARKER_CHILD_AFTER_USER"):
            assert any(marker in (c or "") for c in planner_contents), (marker, planner_contents)
        assert any("thinking" in s["excluded_fields"] for s in full_t["steps"] if s["record"]["type"] == "PLANNER_RESPONSE")

        # Tool calls & untruncated full output + tool error preserved.
        tool_steps = [s for s in full_t["steps"] if s["record"].get("tool_calls")]
        assert tool_steps[0]["record"]["tool_calls"][0]["name"] == "read_file"
        assert tool_steps[0]["record"]["tool_calls"][0]["args"]["Path"] == str(big_file)
        assert any("BIG_CONTENT_" + ("B" * 6500) in (s["record"].get("content") or "") for s in full_t["steps"] if s["record"]["type"] == "GENERIC")
        err_steps = [s for s in full_t["steps"] if s["record"]["type"] == "GENERIC" and s["record"]["status"] == "ERROR"]
        assert err_steps and err_steps[0]["record"].get("error")

        # Verifiable coordinator SYSTEM_MESSAGEs preserve native content; sender=system excluded with metadata intact.
        sys_steps = [s for s in full_t["steps"] if s["record"]["type"] == "SYSTEM_MESSAGE"]
        verified_sys = [s for s in sys_steps if not s["redacted"]]
        unverified_sys = [s for s in sys_steps if s["redacted"]]
        assert any("MARKER_CHILD_ASSIGN" in s["record"]["content"] for s in verified_sys), verified_sys
        assert any("MARKER_SM_FOLLOWUP" in s["record"]["content"] for s in verified_sys), verified_sys
        assert unverified_sys and all(
            "content" not in s["record"]
            and "content" in s["excluded_fields"]
            and s["exclusion_reasons"]["content"] == "unverified_system_message"
            for s in unverified_sys
        )

        # Direct USER_INPUT stripped internal wrappers while recovering user prompt.
        user_steps = [s for s in full_t["steps"] if s["record"]["type"] == "USER_INPUT"]
        assert len(user_steps) == 1
        assert "MARKER_DIRECT_USER" in (user_steps[0]["record"].get("content") or "")
        assert "content.additional_metadata" in user_steps[0]["excluded_fields"]
        assert "content.user_settings_change" in user_steps[0]["excluded_fields"]
        assert user_steps[0]["exclusion_reasons"]["content.additional_metadata"] == "private_context"

        # Pagination reassembly equals full transcript.
        paged_steps = []
        offset = 0
        while True:
            page = invoke(setup_cli, "conversation", "subagent", "transcript",
                          "--project", project, "--parent", parent_id, "--child", child_id,
                          "--offset", str(offset), "--limit", "2")
            paged_steps.extend(page["steps"])
            if not page["has_more"]:
                assert page["next_offset"] is None and page["truncated"] is False and page["truncation_reason"] is None
                break
            assert page["truncated"] is True and page["truncation_reason"] == "page"
            assert page["next_offset"] == offset + len(page["steps"])
            offset = page["next_offset"]
        assert paged_steps == full_t["steps"]

        # Verify subagents.messages matches native mailbox files + read.json verbatim (sanitized).
        full_m = invoke(cli, "conversation", "subagent", "messages",
                        "--project", project, "--parent", parent_id, "--child", child_id,
                        extra_forbidden=("MARKER_GC_REPLY",))
        assert full_m["read_state_present"] is True
        assert full_m["total_messages"] == full_m["scanned_messages"] == len(native_msgs) >= 3, full_m["messages"]
        assert full_m["truncation_reason"] is None
        for got, raw in zip(full_m["messages"], native_msgs, strict=True):
            rec = got["record"]
            top_excluded = {f for f in got["excluded_fields"] if "." not in f and "[" not in f}
            assert set(raw.keys()) == set(rec.keys()) | top_excluded
            assert got["redacted"] is bool(got["excluded_fields"])
            assert set(got["excluded_fields"]) == set(got["exclusion_reasons"].keys())
            assert got["read"] == native_read.get(raw["id"])
            for k in ("id", "sender", "recipient", "priority", "timestamp"):
                assert rec[k] == raw[k]
            if got["verified_coordinator"]:
                assert rec == raw
                assert got["redacted"] is False
            else:
                assert "content" not in rec
                assert "content" in got["excluded_fields"]
                assert got["exclusion_reasons"]["content"] == "unverified_sender_content"
                if raw.get("renderDetails") and "messageTitle" in raw["renderDetails"]:
                    assert "messageTitle" not in rec.get("renderDetails", {})
                    assert "renderDetails.messageTitle" in got["excluded_fields"]
        verified_msgs = [m for m in full_m["messages"] if m["verified_coordinator"]]
        excluded_msgs = [m for m in full_m["messages"] if not m["verified_coordinator"]]
        assert [m["record"]["content"] for m in verified_msgs] == ["MARKER_CHILD_ASSIGN", "MARKER_SM_FOLLOWUP"]
        assert [m["record"]["sourceMetadata"]["tool"]["toolCall"]["name"] for m in verified_msgs] == ["invoke_subagent", "send_message"]
        assert excluded_msgs and all(
            m["record"]["sender"] == "system" and "content" not in m["record"] and m["redacted"] is True
            for m in excluded_msgs
        )

        # 3. Nested grandchild + explicit --brain profile check.
        gc_list = invoke(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", child_id)
        gc_id = gc_list["children"][0]["id"]
        alt_brain = root / "explicit_profile_brain"
        shutil.copytree(brain, alt_brain)
        gc_t = invoke(setup_cli, "conversation", "subagent", "transcript",
                      "--brain", alt_brain, "--project", project, "--parent", child_id, "--child", gc_id)
        assert gc_t["root"] == parent_id and gc_t["parent"] == child_id and gc_t["child"] == gc_id
        assert gc_t["ancestors"] == [child_id, parent_id]
        assert "MARKER_GC_ASSIGN" in gc_t["steps"][0]["record"]["content"]
        assert gc_t["steps"][1]["record"]["content"] == "MARKER_GC_REPLY"

        # 3b. Privacy & unknown-step negatives on cloned alt_brain.
        priv_msg_id = "ffffffff-ffff-4fff-8fff-ffffffffffff"
        gc_msg_dir = alt_brain / gc_id / ".system_generated/messages"
        gc_msg_dir.mkdir(parents=True, exist_ok=True)
        (gc_msg_dir / f"{priv_msg_id}.json").write_text(json.dumps({
            "id": priv_msg_id,
            "sender": "system",
            "recipient": gc_id,
            "priority": "MESSAGE_PRIORITY_HIGH",
            "timestamp": "2026-12-20T00:00:09Z",
            "renderDetails": {"messageTitle": "PRIV_UNVERIFIED_TITLE"},
            "content": "PRIV_UNVERIFIED_CONTENT",
            "sourceMetadata": {"tool": {"toolCall": {"id": "tc-priv", "name": "send_message", "argumentsJson": "{\"Message\":\"PRIV_UNVERIFIED_ARG\"}"}}},
        }))
        priv_m = invoke(setup_cli, "conversation", "subagent", "messages",
                        "--brain", alt_brain, "--project", project, "--parent", child_id, "--child", gc_id,
                        extra_forbidden=("PRIV_UNVERIFIED_TITLE", "PRIV_UNVERIFIED_CONTENT", "PRIV_UNVERIFIED_ARG"))
        priv_row = [m for m in priv_m["messages"] if m["record"]["id"] == priv_msg_id][0]
        assert "sourceMetadata.tool.toolCall.argumentsJson" in priv_row["excluded_fields"]
        assert priv_row["exclusion_reasons"]["sourceMetadata.tool.toolCall.argumentsJson"] == "unverified_sender_content"
        with (alt_brain / gc_id / ".system_generated/logs/transcript_full.jsonl").open("a") as f:
            f.write(json.dumps({
                "step_index": 99, "type": "GENERIC", "status": "DONE", "source": "MODEL",
                "created_at": "2026-12-20T00:00:10Z", "thinking": "PRIV_GENERIC_THOUGHT", "content": "OK",
            }) + "\n")
            f.write(json.dumps({
                "step_index": 100, "type": "CUSTOM_UNKNOWN", "status": "DONE", "source": "SYSTEM",
                "created_at": "2026-12-20T00:00:11Z", "content": "PRIV_UNKNOWN_CONTENT",
                "tool_calls": [{"name": "x", "args": {"Secret": "PRIV_UNKNOWN_TOOL"}}], "safe_flag": True,
            }) + "\n")
        priv_t = invoke(setup_cli, "conversation", "subagent", "transcript",
                        "--brain", alt_brain, "--project", project, "--parent", child_id, "--child", gc_id,
                        extra_forbidden=("PRIV_GENERIC_THOUGHT", "PRIV_UNKNOWN_CONTENT", "PRIV_UNKNOWN_TOOL"))
        assert "thinking" in priv_t["steps"][-2]["excluded_fields"]
        assert priv_t["steps"][-2]["exclusion_reasons"]["thinking"] == "hidden_reasoning"
        assert priv_t["steps"][-1]["record"]["safe_flag"] is True
        assert "content" not in priv_t["steps"][-1]["record"]
        assert "tool_calls" not in priv_t["steps"][-1]["record"]
        assert priv_t["steps"][-1]["exclusion_reasons"]["content"] == "unknown_step_content"

        # 4. Negative cases: unrelated project, wrong parent, symlinked brain/project, malformed JSONL, --limit 0.
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--project", other_project, "--parent", parent_id, "--child", child_id, fail=True)
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--project", project, "--parent", parent_id, "--child", gc_id, fail=True)
        invoke(setup_cli, "conversation", "subagent", "messages",
               "--project", project, "--parent", parent_id, "--child", gc_id, fail=True)
        brain_link = root / "brain_link"
        brain_link.symlink_to(alt_brain)
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--brain", brain_link, "--project", project, "--parent", child_id, "--child", gc_id, fail=True)
        proj_link = root / "proj_link"
        proj_link.symlink_to(project)
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--brain", alt_brain, "--project", proj_link, "--parent", child_id, "--child", gc_id, fail=True)
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--project", project, "--parent", parent_id, "--child", child_id, "--limit", "0", fail=True)
        with (alt_brain / gc_id / ".system_generated/logs/transcript_full.jsonl").open("a") as f:
            f.write("{malformed\n")
        invoke(setup_cli, "conversation", "subagent", "transcript",
               "--brain", alt_brain, "--project", project, "--parent", child_id, "--child", gc_id, fail=True)

print("AGY subagent filesystem history conformance passed.")
