"""Loopback conformance for AGY root session transcript_full.jsonl via local ACP session/list authorization."""

MEMBERS = ["session.transcript"]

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


class RootTranscriptServer:
    def __init__(self, big_file: Path, missing_file: Path):
        self.big_file = big_file
        self.missing_file = missing_file
        self.requests: list[str] = []
        self.root_entered = threading.Event()
        self.root_release = threading.Event()
        self._lock = threading.Lock()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                with outer._lock:
                    outer.requests.append(self.path)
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

    def snapshot_len(self) -> int:
        with self._lock:
            return len(self.requests)

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "root-transcript-conformance"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)

        if "OTHER_PROJECT_PROMPT" in serialized:
            return [{"text": "OTHER_PROJECT_REPLY"}]
        if "CHILD_SECRET_TASK" in serialized and "ROOT_START_PROMPT" not in serialized:
            return [{"text": "CHILD_SECRET_REPLY"}]
        if "ROOT_FOLLOWUP_PROMPT" in serialized:
            return [{"thought": True, "text": "ROOT_SECRET_THOUGHT_2"}, {"text": "ROOT_FINAL_2"}]
        if "ROOT_START_PROMPT" in serialized:
            if fr_count == 0:
                self.root_entered.set()
                self.root_release.wait(timeout=25)
                return [
                    {"thought": True, "text": "ROOT_SECRET_THOUGHT_1"},
                    {"text": "ROOT_PROG_1"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.big_file)}}},
                ]
            if fr_count == 1:
                return [
                    {"text": "ROOT_PROG_2"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.missing_file)}}},
                ]
            if fr_count == 2:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Worker",
                            "Prompt": "CHILD_SECRET_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "ROOT_FINAL_1"}]
        return [{"text": "DEFAULT"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *args):
        self.root_release.set()
        self._server.shutdown()
        self._server.server_close()


def init_dummy_auth(env: dict[str, str]) -> None:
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
    home, other_home, tmp = root / "home", root / "other_home", root / "tmp"
    project, other_project = root / "project", root / "other_project"
    for d in (home, other_home, tmp, project, other_project):
        d.mkdir()
    big_file = project / "big.txt"
    big_file.write_text("ROOT_BIG_" + ("R" * 6500) + "\n", encoding="utf-8")
    missing_file = project / "missing.txt"
    brain = home / ".gemini" / "antigravity-cli" / "brain"

    with RootTranscriptServer(big_file, missing_file) as srv:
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
        other_env = dict(env, HOME=str(other_home), XDG_CONFIG_HOME=str(other_home), XDG_CACHE_HOME=str(other_home))
        init_dummy_auth(env)
        init_dummy_auth(other_env)

        def invoke(cmd, *args, fail=False, run_env=None, extra_forbidden=()):
            res = subprocess.run(
                [*cmd, *args],
                env=run_env or env,
                cwd=root,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if fail:
                assert res.returncode != 0 and not res.stdout, (args, res)
                return None
            assert res.returncode == 0, (args, res.stderr)
            for forbidden in ("ROOT_SECRET_THOUGHT_1", "ROOT_SECRET_THOUGHT_2", "ROOT_CTX_SECRET",
                              "USER_SETTINGS_CHANGE", "OTHER_PROJECT_REPLY", *extra_forbidden):
                assert forbidden not in res.stdout, f"leaked {forbidden} in {args}"
            return json.loads(res.stdout)["result"]

        # 1. Start root session and verify in-flight snapshot while held.
        root_proc = subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "ROOT_START_PROMPT"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            assert srv.root_entered.wait(timeout=20)
            time.sleep(0.2)
            sessions = invoke(setup_cli, "acp", "session", "list", "--project", project)["sessions"]
            root_id = sessions[0]["id"]
            tf_path = brain / root_id / ".system_generated/logs/transcript_full.jsonl"
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if tf_path.exists() and tf_path.read_text(encoding="utf-8").strip():
                    break
                time.sleep(0.05)
            inflight = invoke(cli, "conversation", "transcript", "--project", project, "--session", root_id)
            assert inflight["session"] == root_id
            assert "lifecycle" not in inflight
            assert "ROOT_START_PROMPT" in (inflight["steps"][0]["record"].get("content") or "")
        finally:
            srv.root_release.set()
            _, stderr = root_proc.communicate(timeout=45)
            assert root_proc.returncode == 0, stderr

        # 2. Add a second turn with embedded context and seed a sibling project session.
        subprocess.run(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--session", root_id,
             "--context", (project / "ctx.txt").as_uri(), "ROOT_CTX_SECRET", "--text", "ROOT_FOLLOWUP_PROMPT"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=30,
        )
        other_root_id = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", other_project, "--text", "OTHER_PROJECT_PROMPT"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, text=True, timeout=30,
        ))["result"]["session_id"]

        children = invoke(setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", root_id)["children"]
        assert len(children) == 1
        child_id = children[0]["id"]

        # 3. Oracle parity check with 0 Gemini API requests during conversation transcript.
        req_before = srv.snapshot_len()
        full_t = invoke(cli, "conversation", "transcript", "--project", project, "--session", root_id,
                        extra_forbidden=("CHILD_SECRET_REPLY",))
        assert srv.snapshot_len() == req_before

        native_tf = [json.loads(l) for l in tf_path.read_text(encoding="utf-8").splitlines() if l.strip()]
        assert full_t["project"] == str(project)
        assert full_t["session"] == root_id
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

        planner_contents = [s["record"].get("content") for s in full_t["steps"] if s["record"]["type"] == "PLANNER_RESPONSE"]
        for marker in ("ROOT_PROG_1", "ROOT_PROG_2", "ROOT_FINAL_1", "ROOT_FINAL_2"):
            assert any(marker in (c or "") for c in planner_contents), (marker, planner_contents)
        assert any("ROOT_BIG_" + ("R" * 6500) in (s["record"].get("content") or "") for s in full_t["steps"] if s["record"]["type"] == "GENERIC")
        assert any(s["record"]["type"] == "GENERIC" and s["record"]["status"] == "ERROR" and s["record"].get("error") for s in full_t["steps"])
        user_steps = [s for s in full_t["steps"] if s["record"]["type"] == "USER_INPUT"]
        assert len(user_steps) == 2
        assert "ROOT_START_PROMPT" in (user_steps[0]["record"].get("content") or "")
        assert "ROOT_FOLLOWUP_PROMPT" in (user_steps[1]["record"].get("content") or "")
        assert "content.additional_metadata" in user_steps[1]["excluded_fields"]
        assert user_steps[1]["exclusion_reasons"]["content.additional_metadata"] == "private_context"
        sys_steps = [s for s in full_t["steps"] if s["record"]["type"] == "SYSTEM_MESSAGE"]
        assert sys_steps and all(
            "content" not in s["record"]
            and "content" in s["excluded_fields"]
            and s["exclusion_reasons"]["content"] == "unverified_system_message"
            for s in sys_steps
        )

        # 4. Pagination reassembly matches full transcript.
        paged = []
        offset = 0
        while True:
            page = invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id,
                          "--offset", str(offset), "--limit", "2")
            paged.extend(page["steps"])
            if not page["has_more"]:
                assert page["next_offset"] is None and page["truncated"] is False and page["truncation_reason"] is None
                break
            assert page["truncated"] is True and page["truncation_reason"] == "page"
            offset = page["next_offset"]
        assert paged == full_t["steps"]

        # 5. Negative scoping, spawned child, unrelated home, symlink, and malformed JSONL rejections.
        invoke(setup_cli, "conversation", "transcript", "--project", other_project, "--session", root_id, fail=True)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", other_root_id, fail=True)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", child_id, fail=True)
        invoke(setup_cli, "conversation", "transcript", "--brain", brain, "--project", project, "--session", root_id, fail=True)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id, "--limit", "0", fail=True)

        # Unrelated HOME even with a copied brain directory fails closed.
        other_brain = other_home / ".gemini" / "antigravity-cli" / "brain"
        other_brain.mkdir(parents=True, exist_ok=True)
        shutil.copytree(brain / root_id, other_brain / root_id)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id,
               fail=True, run_env=other_env)

        home_link = root / "home_link"
        home_link.symlink_to(home)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id,
               fail=True, run_env=dict(env, HOME=str(home_link)))
        proj_link = root / "proj_link"
        proj_link.symlink_to(project)
        invoke(setup_cli, "conversation", "transcript", "--project", proj_link, "--session", root_id, fail=True)

        tf_copy = root / "tf_real.jsonl"
        shutil.copy2(tf_path, tf_copy)
        tf_path.unlink()
        tf_path.symlink_to(tf_copy)
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id, fail=True)
        tf_path.unlink()
        tf_path.write_text("{malformed\n", encoding="utf-8")
        invoke(setup_cli, "conversation", "transcript", "--project", project, "--session", root_id, fail=True)

print("AGY root transcript conformance passed.")
