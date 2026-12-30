"""Check disposable ACP child and project/home isolation for `antigravity conversation resolve`."""

MEMBERS = ["session.resolve"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import init_dummy_auth, isolated_env, normalized_home_entries


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class NestedResolveServer:
    def __init__(self):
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

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "resolve-cleanup"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        has_fr = any(any("functionResponse" in p for p in c.get("parts", [])) for c in contents)
        if "GC_CLEANUP_TASK" in serialized and "CHILD_CLEANUP_TASK" not in serialized:
            return [{"text": "GC_CLEANUP_OK"}]
        if "CHILD_CLEANUP_TASK" in serialized and "ROOT_CLEANUP_SPAWN" not in serialized:
            if not has_fr:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Cleanup Grandchild",
                            "Prompt": "GC_CLEANUP_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "CHILD_CLEANUP_OK"}]
        if "ROOT_CLEANUP_SPAWN" in serialized and not has_fr:
            return [{
                "functionCall": {
                    "name": "invoke_subagent",
                    "args": {
                        "TypeName": "self",
                        "Role": "Cleanup Child",
                        "Prompt": "CHILD_CLEANUP_TASK",
                        "Workspace": "inherit",
                    },
                }
            }]
        return [{"text": "ROOT_CLEANUP_OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, NestedResolveServer() as srv:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    (project / "marker.txt").write_text("untouched\n", encoding="utf-8")
    (other / "marker.txt").write_text("untouched\n", encoding="utf-8")
    env = isolated_env(home, tmp, base_url=srv.url)
    init_dummy_auth(env, home)
    brain = home / ".gemini" / "antigravity-cli" / "brain"

    root_id = json.loads(subprocess.check_output(
        [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "ROOT_CLEANUP_SPAWN"],
        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=45,
    ))["result"]["session_id"]
    child_id = json.loads(subprocess.check_output(
        [*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", root_id],
        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=15,
    ))["result"]["children"][0]["id"]
    gc_id = json.loads(subprocess.check_output(
        [*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", child_id],
        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=15,
    ))["result"]["children"][0]["id"]

    before_project, before_other, before_brain = snapshot(project), snapshot(other), snapshot(brain)
    before_home = normalized_home_entries(home)
    tx_before = {
        sid: (brain / sid / ".system_generated/logs/transcript.jsonl").read_text(encoding="utf-8")
        for sid in (root_id, child_id, gc_id)
    }

    for target_id, expected_parent in ((root_id, None), (child_id, root_id), (gc_id, child_id)):
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            pid = None
            with subprocess.Popen(
                [*cli, "conversation", "resolve", "--project", project, "--session", target_id],
                env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ) as proc:
                try:
                    pid = child(proc, " acp")
                    if sig:
                        proc.send_signal(sig)
                    out, err = proc.communicate(timeout=40)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        result = json.loads(out)["result"]
                        assert result == {
                            "session_id": target_id,
                            "parent_id": expected_parent,
                            "root_id": root_id,
                            "project": str(project),
                        }
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            if pid is not None:
                wait_for_exit(pid)
            assert not list(tmp.glob("harnctl-*"))
            assert not list(root.rglob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(other) == before_other
            assert snapshot(brain) == before_brain
            after_home = normalized_home_entries(home)
            assert before_home <= after_home and (after_home - before_home) <= {".gemini/antigravity-cli/cache/conversation_metadata.json"}

    # Unrelated project must fail closed without stdout disclosure or project/home residue.
    res = subprocess.run(
        [*setup_cli, "conversation", "resolve", "--project", other, "--session", gc_id],
        env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
    )
    assert res.returncode != 0 and not res.stdout
    assert not list(tmp.glob("harnctl-*"))
    assert snapshot(project) == before_project and snapshot(other) == before_other
    assert snapshot(brain) == before_brain
    after_home = normalized_home_entries(home)
    assert before_home <= after_home and (after_home - before_home) <= {".gemini/antigravity-cli/cache/conversation_metadata.json"}
    for sid, content in tx_before.items():
        assert (brain / sid / ".system_generated/logs/transcript.jsonl").read_text(encoding="utf-8") == content
