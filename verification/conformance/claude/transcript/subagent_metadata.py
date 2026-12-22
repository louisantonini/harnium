"""Verify persisted child metadata across nesting, stop_task, follow-ups, scope, and path safety."""

MEMBERS = ["session.subagent.metadata"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl

SECRET_DESC = "SECRET_CHILD_DESC_REDACT"
SECRET_PROMPT = "SECRET_CHILD_PROMPT_REDACT"


def _last_user_text(body: dict) -> tuple[bool, str]:
    for msg in reversed(body.get("messages", [])):
        if msg.get("role") == "user":
            content = msg.get("content", "")
            if isinstance(content, str):
                return False, content
            if isinstance(content, list) and content:
                tail = content[-1]
                is_tr = isinstance(tail, dict) and tail.get("type") == "tool_result"
                texts = " ".join(
                    b.get("text", "") for b in content if isinstance(b, dict) and b.get("type") == "text"
                )
                return is_tr, texts
            return False, ""
    return False, ""


class MetaMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _emit(self, kind: str, **fields) -> None:
        data = json.dumps({"type": kind, **fields})
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        all_msgs = json.dumps(body.get("messages", []))
        is_tr, last_text = _last_user_text(body)

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        try:
            self._emit(
                "message_start",
                message=dict(
                    id="msg_meta",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=8, output_tokens=0),
                ),
            )
            if not is_tr and "spawn-nested" in last_text and "toolu_p1" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_p1", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description=SECRET_DESC, prompt=f"child-spawn-gc {SECRET_PROMPT}",
                    subagent_type="general-purpose", run_in_background=False,
                ))))
                stop_reason = "tool_use"
            elif not is_tr and "child-spawn-gc" in last_text and "toolu_c1" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_c1", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description=SECRET_DESC, prompt=f"gc-hello {SECRET_PROMPT}",
                    subagent_type="Explore", run_in_background=False,
                ))))
                stop_reason = "tool_use"
            elif not is_tr and "gc-hello" in last_text:
                self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="gc-done"))
                stop_reason = "end_turn"
            elif not is_tr and "spawn-bg" in last_text and "toolu_bg" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_bg", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description=SECRET_DESC, prompt=f"hold-bg {SECRET_PROMPT}",
                    subagent_type="Explore", run_in_background=True,
                ))))
                stop_reason = "tool_use"
            elif not is_tr and "hold-bg" in last_text:
                self.server.bg_entered.set()
                self.server.bg_release.wait(timeout=20)
                self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="bg-done"))
                stop_reason = "end_turn"
            elif not is_tr and "send-to:" in last_text and "toolu_sm" not in all_msgs:
                match = re.search(r"send-to:([A-Za-z0-9_-]+)", last_text)
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_sm", name="SendMessage", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    to=match.group(1), message=f"hold-fu {SECRET_PROMPT}", summary=SECRET_DESC,
                ))))
                stop_reason = "tool_use"
            elif not is_tr and "hold-fu" in last_text:
                self.server.fu_entered.set()
                self.server.fu_release.wait(timeout=20)
                self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="fu-done"))
                stop_reason = "end_turn"
            else:
                self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="ok"))
                stop_reason = "end_turn"

            self._emit("content_block_stop", index=0)
            self._emit("message_delta", delta=dict(stop_reason=stop_reason, stop_sequence=None), usage=dict(output_tokens=1))
            self._emit("message_stop")
        except (BrokenPipeError, ConnectionResetError):
            pass


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), MetaMessages) as server:
        server.bg_entered = threading.Event()
        server.bg_release = threading.Event()
        server.fu_entered = threading.Event()
        server.fu_release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()

        home = Path(tmp).resolve()
        config = home / ".claude"
        config.mkdir(mode=0o700)
        project = home / "project"
        other_project = home / "other_project"
        project.mkdir(mode=0o700)
        other_project.mkdir(mode=0o700)
        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        )

        def invoke(*args, check=True):
            return subprocess.run(
                [*harnctl, *args],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=15,
                check=check,
            )

        def read_meta(sid: str, *extra: str) -> dict:
            res = invoke("transcript", "subagent", "metadata", "--project", str(project), *extra, sid)
            for secret in (SECRET_DESC, SECRET_PROMPT, str(home)):
                assert secret not in res.stdout, f"leaked {secret!r}"
            body = json.loads(res.stdout)
            assert body["meta"] == {
                "harness": "claude",
                "namespace": "transcript",
                "binding": "session.subagent.metadata",
                "implementation": "session-transcript",
                "outcome": "observed",
            }
            return body["result"]

        # Plain session without subagents
        plain_out = subprocess.check_output(
            ["claude", "-p", "--output-format", "json", "plain-session"],
            cwd=project, env=env, stdin=subprocess.DEVNULL, text=True, timeout=20,
        )
        plain_sid = json.loads(plain_out)["session_id"]
        assert read_meta(plain_sid) == {"session_id": plain_sid, "subagents": []}

        # 1. Nested depth-1 and depth-2 children + SendMessage follow-up
        nested_out = subprocess.check_output(
            [
                "claude", "-p", "--output-format", "json",
                "--tools", "Agent,SendMessage", "--allowedTools", "Agent,SendMessage",
                "--", "spawn-nested",
            ],
            cwd=project, env=env, stdin=subprocess.DEVNULL, text=True, timeout=20,
        )
        def raw_meta(session_id: str, aid: str) -> dict:
            path, = (config / "projects").glob(f"*/{session_id}/subagents/agent-{aid}.meta.json")
            return json.loads(path.read_text())

        sid = json.loads(nested_out)["session_id"]
        meta1 = read_meta(sid)
        assert meta1["session_id"] == sid and len(meta1["subagents"]) == 2, meta1
        by_depth = {row["spawn_depth"]: row for row in meta1["subagents"]}
        child = by_depth[1]
        grandchild = by_depth[2]
        raw_child = raw_meta(sid, child["agent_id"])
        raw_gc = raw_meta(sid, grandchild["agent_id"])
        assert child["parent_agent_id"] is None and child["finished"] is True and child["stopped_by_user"] is raw_child.get("stoppedByUser")
        assert grandchild["parent_agent_id"] == child["agent_id"] and grandchild["finished"] is True and grandchild["stopped_by_user"] is raw_gc.get("stoppedByUser")
        assert grandchild["tool_use_id"] == "toolu_c1" and child["tool_use_id"] == "toolu_p1"

        only_gc = read_meta(sid, "--agent", grandchild["agent_id"])
        assert only_gc["subagents"] == [grandchild]

        # SendMessage follow-up clears finished while active and restores it on completion.
        fu_proc = subprocess.Popen(
            [
                "claude", "-p", "--resume", sid, "--output-format", "json",
                "--tools", "Agent,SendMessage", "--allowedTools", "Agent,SendMessage",
                "--", f"send-to:{child['agent_id']}",
            ],
            cwd=project, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            assert server.fu_entered.wait(timeout=10)
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                during_fu = read_meta(sid, "--agent", child["agent_id"])["subagents"][0]
                if not during_fu["finished"]:
                    break
                time.sleep(0.05)
            assert during_fu["finished"] is raw_meta(sid, child["agent_id"]).get("finished")
            assert during_fu["finished"] is not True
            server.fu_release.set()
            assert fu_proc.wait(timeout=15) == 0
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                after_fu = read_meta(sid, "--agent", child["agent_id"])["subagents"][0]
                if after_fu["finished"]:
                    break
                time.sleep(0.05)
            assert after_fu["finished"] is True
        finally:
            server.fu_release.set()
            if fu_proc.poll() is None:
                fu_proc.kill()
                fu_proc.wait(timeout=5)

        # 2. Running background child vs stop_task transition in stream-json
        proc = subprocess.Popen(
            [
                "claude", "-p",
                "--input-format", "stream-json",
                "--output-format", "stream-json",
                "--verbose",
                "--tools", "Agent",
                "--allowedTools", "Agent",
            ],
            cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        q = queue.Queue()
        threading.Thread(
            target=lambda: ([q.put(json.loads(l)) for l in proc.stdout if l.strip()], q.put(None)),
            daemon=True,
        ).start()
        try:
            proc.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "spawn-bg"}}) + "\n")
            proc.stdin.flush()
            bg_start = None
            bg_sid = None
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                item = q.get(timeout=max(0.05, deadline - time.monotonic()))
                if item is None:
                    break
                if item.get("type") == "system" and item.get("subtype") == "task_started":
                    bg_start = item
                if item.get("type") == "result":
                    bg_sid = item["session_id"]
                    break
            assert bg_start is not None and bg_sid is not None
            assert server.bg_entered.wait(timeout=8)
            bg_id = bg_start["task_id"]

            while_running = read_meta(bg_sid, "--agent", bg_id)["subagents"][0]
            raw_running = raw_meta(bg_sid, bg_id)
            assert while_running["request_shape"] == "background"
            assert while_running["finished"] is raw_running.get("finished") and while_running["finished"] is not True
            assert while_running["stopped_by_user"] is raw_running.get("stoppedByUser") and while_running["stopped_by_user"] is not True

            proc.stdin.write(json.dumps({"type": "control_request", "request_id": "stop-bg", "request": {"subtype": "stop_task", "task_id": bg_id}}) + "\n")
            proc.stdin.flush()
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                after_stop = read_meta(bg_sid, "--agent", bg_id)["subagents"][0]
                if after_stop["stopped_by_user"]:
                    break
                time.sleep(0.05)
            raw_stopped = raw_meta(bg_sid, bg_id)
            assert after_stop["stopped_by_user"] is True and after_stop["finished"] is raw_stopped.get("finished") and after_stop["finished"] is not True
            server.bg_release.set()
            proc.stdin.close()
            proc.wait(timeout=8)
        finally:
            server.bg_release.set()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            server.shutdown()
            server.server_close()

        # 3. Scope & path safety negative checks against real persisted store
        for bad_args in (
            ("--project", str(other_project), sid),
            ("--project", str(project), child["agent_id"]),
            ("--project", str(project), "--agent", child["agent_id"], plain_sid),
            ("--project", str(project), "--agent", bg_id, sid),
            ("--project", str(project), "--agent", "missing-agent-id", sid),
            ("--project", str(project), "--agent", "../escape", sid),
        ):
            fail = invoke("transcript", "subagent", "metadata", *bad_args, check=False)
            assert fail.returncode != 0 and not fail.stdout, (bad_args, fail.returncode, fail.stdout)

        sub_dir = next((config / "projects").glob(f"*/{sid}/subagents"))
        outside = home / "outside.json"
        outside.write_text('{"spawnDepth":1,"finished":true}')
        sym = sub_dir / "agent-asym9999999999999.meta.json"
        sym.symlink_to(outside)
        assert invoke("transcript", "subagent", "metadata", "--project", str(project), sid, check=False).returncode != 0
        assert invoke("transcript", "subagent", "metadata", "--project", str(project), "--agent", "asym9999999999999", sid, check=False).returncode != 0
    print("Persisted child metadata matched nesting, stop_task, follow-up, scope, and path safety.")


if __name__ == "__main__":
    main()
