"""Persisted child metadata reads leave no residue across valid, failure, symlink, and sibling runs."""

MEMBERS = ["session.subagent.metadata"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from filesystem_fixture import reader, snapshot


class NestedFixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _emit(self, kind: str, **fields) -> None:
        data = json.dumps({"type": kind, **fields})
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        all_msgs = json.dumps(body.get("messages", []))
        last_user = ""
        for msg in reversed(body.get("messages", [])):
            if msg.get("role") == "user":
                last_user = json.dumps(msg.get("content", ""))
                break

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self._emit(
            "message_start",
            message=dict(
                id="msg_cu_meta",
                type="message",
                role="assistant",
                model=body["model"],
                content=[],
                usage=dict(input_tokens=8, output_tokens=0),
            ),
        )
        if "spawn-nested" in last_user and "toolu_p1" not in all_msgs:
            self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_p1", name="Agent", input={}))
            self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                description="worker", prompt="child-hello", subagent_type="Explore", run_in_background=False,
            ))))
            sr = "tool_use"
        elif "child-hello" in last_user and "tool_result" not in last_user:
            self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="child-done"))
            sr = "end_turn"
        else:
            self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text="ok"))
            sr = "end_turn"
        self._emit("content_block_stop", index=0)
        self._emit("message_delta", delta=dict(stop_reason=sr, stop_sequence=None), usage=dict(output_tokens=1))
        self._emit("message_stop")


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    (root / ".claude").mkdir(mode=0o700)
    project = root / "project"
    other = root / "other"
    project.mkdir(mode=0o700)
    other.mkdir(mode=0o700)
    (project / "marker.txt").write_text("keep\n")

    server = ThreadingHTTPServer(("127.0.0.1", 0), NestedFixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(root),
            TMPDIR=str(root),
            CLAUDE_CONFIG_DIR=str(root / ".claude"),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        )
        p = subprocess.run(
            ["claude", "-p", "--tools", "Agent", "--allowedTools", "Agent", "--output-format", "json", "spawn-nested"],
            cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
        )
        sid = json.loads(p.stdout)["session_id"]
        sib = subprocess.run(
            ["claude", "-p", "--output-format", "json", "sibling-plain"],
            cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
        )
        sib_sid = json.loads(sib.stdout)["session_id"]
    finally:
        server.shutdown()
        server.server_close()

    read = reader("claude", root, project)
    meta = read("transcript", "subagent", "metadata", "--project", project, sid)
    assert len(meta["subagents"]) == 1 and meta["subagents"][0]["finished"] is True
    agent_id = meta["subagents"][0]["agent_id"]
    one = read("transcript", "subagent", "metadata", "--project", project, "--agent", agent_id, sid)
    assert one == meta
    assert read("transcript", "subagent", "metadata", "--project", project, sib_sid) == {"session_id": sib_sid, "subagents": []}

    before = snapshot(root)
    read("transcript", "subagent", "metadata", "--project", other, sid, fail=True)
    read("transcript", "subagent", "metadata", "--project", project, agent_id, fail=True)
    read("transcript", "subagent", "metadata", "--project", project, "--agent", agent_id, sib_sid, fail=True)
    read("transcript", "subagent", "metadata", "--project", project, "--agent", "../escape", sid, fail=True)
    assert snapshot(root) == before
    assert read("transcript", "subagent", "metadata", "--project", project, sid) == meta
