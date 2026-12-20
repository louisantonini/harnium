"""Loopback conformance for ACP turn streams (events, tool-calls, text) and session new/list against raw agy acp."""

MEMBERS = [
    "acp.turn.events",
    "acp.turn.tool-calls",
    "acp.turn.text",
    "acp.turn.prompt",
    "acp.turn.steer",
    "acp.session.close",
    "acp.session.new",
    "acp.session.list",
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


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LoopbackGeminiServer:
    def __init__(self, secret_path: Path):
        self.secret_path = secret_path
        self.steer_second_arrived = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                serialized = json.dumps(body.get("contents", []))
                if "flash-lite" not in self.path and "STEER_FIRST_PROBE" in serialized and "STEER_SECOND_PROBE" not in serialized:
                    chunk1 = {
                        "candidates": [
                            {"content": {"parts": [{"text": "STEER_PRE_1 "}], "role": "model"}, "index": 0}
                        ],
                    }
                    chunk2 = {
                        "candidates": [
                            {"content": {"parts": [{"text": "STEER_FIRST_END "}], "role": "model"}, "finishReason": "STOP", "index": 0}
                        ],
                        "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 3, "totalTokenCount": 8},
                    }
                    try:
                        self.send_response(200)
                        self.send_header("Content-Type", "text/event-stream")
                        self.send_header("Connection", "close")
                        self.end_headers()
                        self.wfile.write(f"data: {json.dumps(chunk1)}\n\n".encode("utf-8"))
                        self.wfile.flush()
                        outer.steer_second_arrived.wait(timeout=15)
                        self.wfile.write(f"data: {json.dumps(chunk2)}\n\n".encode("utf-8"))
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        pass
                    return
                if "flash-lite" not in self.path and "STEER_SECOND_PROBE" in serialized:
                    outer.steer_second_arrived.set()
                parts = outer._reply_parts(self.path, body)
                chunk = {
                    "candidates": [
                        {"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}
                    ],
                    "usageMetadata": {"promptTokenCount": 11, "candidatesTokenCount": 4, "totalTokenCount": 15},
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
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)
        if "STREAM_TEXT_PROBE" in serialized:
            return [
                {"thought": True, "text": "STREAM_SECRET_THOUGHT"},
                {"text": "STREAM_HELLO_"},
                {"text": "WORLD"},
            ]
        if "EVENTS_TOOL_PROBE" in serialized:
            if fr_count == 0:
                return [
                    {"thought": True, "text": "EVENTS_SECRET_THOUGHT"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.secret_path)}}},
                ]
            return [{"text": "EVENTS_TOOL_DONE"}]
        if "STEER_SECOND_PROBE" in serialized:
            return [
                {"thought": True, "text": "STEER_SECRET_THOUGHT"},
                {"text": "STEER_POST_2"},
            ]
        return [{"text": "DEFAULT_OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def raw_rpc_sequence(env: dict[str, str], cwd: Path, calls: list[tuple[str, dict]]) -> list[tuple[dict, list[dict]]]:
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            assert proc.stdin is not None and proc.stdout is not None
            outputs: list[tuple[dict, list[dict]]] = []
            for req_id, (method, params) in enumerate(calls, start=1):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                proc.stdin.flush()
                notes: list[dict] = []
                deadline = time.monotonic() + 25
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if not line:
                            break
                        msg = json.loads(line)
                        if msg.get("id") == req_id:
                            outputs.append((msg["result"], notes))
                            break
                        notes.append(msg)
                else:
                    raise TimeoutError(f"raw agy acp {method} timed out")
            return outputs
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    secret_file = project / "secret_note.txt"
    secret_file.write_text("SECRET_FILE_BODY_Z9\n", encoding="utf-8")

    with LoopbackGeminiServer(secret_file) as srv:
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
        raw_rpc_sequence(
            env,
            home,
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("authenticate", {"methodId": "gemini-api-key"}),
            ],
        )

        # 1. acp.session.new parity against raw agy acp session/new
        raw_new_res, _ = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/new", {"cwd": str(project), "mcpServers": []}),
            ],
        )[1]
        new_proc = subprocess.run(
            [*cli, "acp", "session", "new", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
        )
        new_res = json.loads(new_proc.stdout)["result"]
        assert new_res["project"] == str(project)
        assert new_res["models"] == raw_new_res.get("models")
        assert new_res["modes"] == raw_new_res.get("modes")
        assert new_res["config_options"] == raw_new_res.get("configOptions")
        assert new_res["meta"] == raw_new_res.get("_meta")

        # 2. acp.turn.events + acp.turn.tool-calls against raw agy acp session/prompt oracle
        ev_proc = subprocess.run(
            [*cli, "acp", "turn", "events", "--tools", "--project", project, "--text", "EVENTS_TOOL_PROBE"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        assert "EVENTS_SECRET_THOUGHT" not in ev_proc.stdout
        assert "SECRET_FILE_BODY_Z9" not in ev_proc.stdout
        assert "secret_note.txt" not in ev_proc.stdout
        ev_rows = [json.loads(line)["result"] for line in ev_proc.stdout.splitlines() if line.strip()]
        ev_names = [r["event"] for r in ev_rows]
        assert ev_names[0] == "session_created"
        assert ev_names[1] == "turn_active", ev_names
        assert "agent_thought_chunk" in ev_names, ev_names
        thought_ev = next(r for r in ev_rows if r["event"] == "agent_thought_chunk")
        assert thought_ev["redacted"] is True and thought_ev["redacted_reason"] == "hidden_reasoning"
        assert "tool_call" in ev_names, ev_names
        tc_ev = next(r for r in ev_rows if r["event"] == "tool_call")
        assert tc_ev["name"] == "read_file" and tc_ev["redacted"] is True, tc_ev
        assert any(
            r.get("event") in ("tool_call", "tool_call_update")
            and r.get("tool_call_id") == tc_ev["tool_call_id"]
            and r.get("status") == "completed"
            for r in ev_rows
        ), ev_rows
        assert ev_names.index("turn_active") < ev_names.index("agent_thought_chunk") < ev_names.index("tool_call")
        assert ev_names[-1] == "turn_completed"

        raw_ev_seq = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/new", {"cwd": str(project), "mcpServers": []}),
            ],
        )
        raw_sid = raw_ev_seq[1][0]["sessionId"]
        raw_prompt_res, raw_prompt_notes = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/resume", {"sessionId": raw_sid, "cwd": str(project), "mcpServers": []}),
                ("session/prompt", {"sessionId": raw_sid, "prompt": [{"type": "text", "text": "EVENTS_TOOL_PROBE"}]}),
            ],
        )[2]
        assert ev_rows[-1]["stop_reason"] == raw_prompt_res["stopReason"]
        assert ev_rows[-1].get("usage") == raw_prompt_res.get("usage")
        assert ev_rows[-1].get("meta") == raw_prompt_res.get("_meta")
        raw_kinds = [n["params"]["update"]["sessionUpdate"] for n in raw_prompt_notes if n.get("method") == "session/update"]
        assert "agent_thought_chunk" in raw_kinds and "tool_call" in raw_kinds

        # 2b. acp.turn.prompt (acp turn start) matches raw agy acp oracle with full turn_updates, tool_calls, and omitted markers
        prompt_proc = subprocess.run(
            [*cli, "acp", "turn", "start", "--project", project, "--include-context", "--text", "EVENTS_TOOL_PROBE"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        assert "EVENTS_SECRET_THOUGHT" not in prompt_proc.stdout
        assert "SECRET_FILE_BODY_Z9" not in prompt_proc.stdout
        assert "secret_note.txt" not in prompt_proc.stdout
        prompt_res = json.loads(prompt_proc.stdout)["result"]
        assert prompt_res["stop_reason"] == raw_prompt_res["stopReason"]
        assert prompt_res.get("usage") == raw_prompt_res.get("usage")
        assert prompt_res.get("response_meta") == raw_prompt_res.get("_meta")
        prompt_updates = prompt_res["turn_updates"]
        assert prompt_res["updates"] == len(prompt_updates) == len(raw_prompt_notes), (
            prompt_res["updates"], len(prompt_updates), len(raw_prompt_notes)
        )
        prompt_kinds = [u["session_update"] for u in prompt_updates]
        assert sorted(prompt_kinds) == sorted(raw_kinds), (prompt_kinds, raw_kinds)
        assert [k for k in prompt_kinds if k != "usage_update"] == [
            k for k in raw_kinds if k != "usage_update"
        ], (prompt_kinds, raw_kinds)
        assert [u["seq"] for u in prompt_updates] == list(range(len(raw_prompt_notes)))
        assert prompt_res["omitted"]["agent_thought_chunk"]["omitted"] is True
        assert prompt_res["omitted"]["agent_thought_chunk"]["count"] == raw_kinds.count("agent_thought_chunk")
        assert prompt_res["omitted"]["agent_thought_chunk"]["reason"] == "hidden_reasoning"
        expected_tool_count = sum(1 for k in raw_kinds if k in ("tool_call", "tool_call_update"))
        assert len(prompt_res["tool_calls"]) == expected_tool_count
        assert all(tc["redacted"] is True for tc in prompt_res["tool_calls"])
        assert any(tc["name"] == "read_file" and tc["status"] == "completed" for tc in prompt_res["tool_calls"])

        # 2c. acp.session.close (acp turn events --close) emits session_closed and preserves close response meta
        raw_close_seq = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/new", {"cwd": str(project), "mcpServers": []}),
            ],
        )
        raw_close_sid = raw_close_seq[1][0]["sessionId"]
        raw_close_res, _ = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/resume", {"sessionId": raw_close_sid, "cwd": str(project), "mcpServers": []}),
                ("session/close", {"sessionId": raw_close_sid}),
            ],
        )[2]
        close_proc = subprocess.run(
            [*cli, "acp", "turn", "events", "--close", "--project", project, "--text", "DEFAULT_OK"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        close_rows = [json.loads(line)["result"] for line in close_proc.stdout.splitlines() if line.strip()]
        assert close_rows[-2]["event"] == "turn_completed"
        assert close_rows[-1]["event"] == "session_closed"
        assert close_rows[-1].get("meta") == raw_close_res.get("_meta")

        # 2d. acp.turn.steer preserves boundary attribution, updates, omitted thought markers, and usage against real agy acp
        steer_proc = subprocess.run(
            [
                *cli,
                "acp",
                "turn",
                "steer",
                "--project",
                project,
                "--text",
                "STEER_FIRST_PROBE",
                "--steer",
                "STEER_SECOND_PROBE",
            ],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        assert "STEER_SECRET_THOUGHT" not in steer_proc.stdout
        steer_res = json.loads(steer_proc.stdout)["result"]
        assert steer_res["session_id"]
        assert steer_res["stop_reason"] == "end_turn" and steer_res["steer_stop_reason"] == "end_turn"
        assert "STEER_PRE_1" in steer_res["pre_steer_text"]
        assert "STEER_POST_2" in steer_res["post_steer_text"]
        assert steer_res["text"] == steer_res["pre_steer_text"] + steer_res["post_steer_text"]
        assert steer_res["steer_boundary"]["trigger_update_index"] is not None
        assert steer_res["updates"] == len(steer_res["turn_updates"])
        assert steer_res["omitted"]["agent_thought_chunk"]["omitted"] is True
        assert steer_res["truncated"] is False and steer_res["truncation_reason"] is None

        # 3. acp.turn.text (acp turn stream) preserves completion usage/meta, redacts thoughts, and bounds with --max-chunks
        stream_proc = subprocess.run(
            [*cli, "acp", "turn", "stream", "--project", project, "--text", "STREAM_TEXT_PROBE"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        assert "STREAM_SECRET_THOUGHT" not in stream_proc.stdout
        stream_rows = [json.loads(line)["result"] for line in stream_proc.stdout.splitlines() if line.strip()]
        chunks = [r for r in stream_rows if r["event"] == "chunk"]
        complete = stream_rows[-1]
        assert complete["event"] == "complete"
        assert "".join(c["text"] for c in chunks) == "STREAM_HELLO_WORLD"
        assert complete["chunks"] == len(chunks)
        assert complete["bytes"] == len("STREAM_HELLO_WORLD")
        assert complete["stop_reason"] == "end_turn"
        raw_stream_seq = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/new", {"cwd": str(project), "mcpServers": []}),
            ],
        )
        raw_stream_sid = raw_stream_seq[1][0]["sessionId"]
        raw_stream_res, raw_stream_notes = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/resume", {"sessionId": raw_stream_sid, "cwd": str(project), "mcpServers": []}),
                ("session/prompt", {"sessionId": raw_stream_sid, "prompt": [{"type": "text", "text": "STREAM_TEXT_PROBE"}]}),
            ],
        )[2]
        assert any(
            n.get("method") == "session/update"
            and n["params"]["update"]["sessionUpdate"] == "agent_thought_chunk"
            for n in raw_stream_notes
        ), raw_stream_notes
        assert complete.get("usage") == raw_stream_res.get("usage"), (complete, raw_stream_res)
        assert complete.get("meta") == raw_stream_res.get("_meta"), (complete, raw_stream_res)

        trunc_proc = subprocess.run(
            [*cli, "acp", "turn", "stream", "--project", project, "--max-chunks", "1", "--text", "STREAM_TEXT_PROBE"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        trunc_rows = [json.loads(line)["result"] for line in trunc_proc.stdout.splitlines() if line.strip()]
        assert trunc_rows[-1]["event"] == "truncated" and trunc_rows[-1]["reason"] == "max_chunks"
        assert trunc_rows[-1]["chunks"] == 1

        # 4. acp.session.list matches raw agy acp session/list (filtered to exact project) and counts exclusions
        subprocess.run(
            [*cli, "acp", "turn", "start", "--project", other, "--text", "OTHER_PROJ_MARKER"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45, check=True,
        )
        raw_list_res, _ = raw_rpc_sequence(
            env,
            Path("/var/empty"),
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("session/list", {"cwd": str(project)}),
            ],
        )[1]
        list_proc = subprocess.run(
            [*cli, "acp", "session", "list", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True,
        )
        list_res = json.loads(list_proc.stdout)["result"]
        expected_sessions = [s for s in raw_list_res["sessions"] if s["cwd"] == str(project)]
        expected_by_id = {s["sessionId"]: s for s in expected_sessions}
        actual_by_id = {s["id"]: s for s in list_res["sessions"]}
        assert len(list_res["sessions"]) == len(expected_sessions)
        assert set(actual_by_id) == set(expected_by_id), (list_res, raw_list_res)
        for sid, raw_s in expected_by_id.items():
            act_s = actual_by_id[sid]
            assert act_s["cwd"] == raw_s["cwd"]
            assert act_s["title"] == raw_s.get("title")
            assert act_s["updated_at"] == raw_s.get("updatedAt")
            assert act_s["meta"] == raw_s.get("_meta")
        assert list_res["excluded_count"] >= 1
        assert list_res["excluded_count"] == len(raw_list_res["sessions"]) - len(expected_sessions)
        assert list_res["next_cursor"] == raw_list_res.get("nextCursor")
        assert list_res["meta"] == raw_list_res.get("_meta")

print("AGY live loopback conformance for turn streams, tool calls, session new/list passed.")
