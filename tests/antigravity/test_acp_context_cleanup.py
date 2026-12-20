"""Verify cleanup/antigravity/acp/context.py exact-ID cleanup on normal and failure paths in isolated loopback."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "cleanup"))
sys.path.insert(0, str(ROOT / "cleanup" / "antigravity"))
sys.path.insert(0, str(ROOT / "tools"))

from inventory import load, report
from loopback_fixture import UUID_RE, init_dummy_auth, isolated_env
from suite import check_trace

BINARY = Path(os.environ.get("HARNCTL_BIN", ROOT / "target/debug/harnctl")).resolve()
CONTEXT_SCRIPT = ROOT / "cleanup" / "antigravity" / "acp" / "context.py"
LABEL_RE = re.compile(r"Public label: ([0-9a-f]+)\.")
SECRET_RE = re.compile(r"Recall value: ([0-9a-f]+)\.")


class _ContextLoopbackServer:
    """Loopback Gemini SSE responder reflecting label/secret strictly from request contents."""

    def __init__(self, *, omit_secret_on_recall: bool = False, fail_on_context_model_call: bool = False):
        self.omit_secret_on_recall = omit_secret_on_recall
        self.fail_on_context_model_call = fail_on_context_model_call
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                raw = self.rfile.read(length).decode("utf-8", "replace")
                body = json.loads(raw) if raw else {}
                contents = body.get("contents", [])
                texts = [
                    part.get("text", "")
                    for entry in contents
                    for part in entry.get("parts", [])
                ]
                joined = "\n".join(texts)
                user_req = next(
                    (text for text in reversed(texts) if "<USER_REQUEST>" in text),
                    texts[-1] if texts else "",
                )

                if (
                    outer.fail_on_context_model_call
                    and "flash-lite" not in self.path
                    and "Return only the public label" in user_req
                ):
                    self.send_response(500)
                    self.send_header("Content-Length", "0")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    return

                if "Return only the public label" in user_req:
                    match = LABEL_RE.search(user_req)
                    reply = match.group(1) if match else "MISSING_LABEL"
                elif "Return the recall value" in user_req:
                    match = None if outer.omit_secret_on_recall else SECRET_RE.search(joined)
                    reply = match.group(1) if match else "NONE"
                else:
                    reply = "OK"

                chunk = {
                    "candidates": [
                        {
                            "content": {"parts": [{"text": reply}], "role": "model"},
                            "finishReason": "STOP",
                            "index": 0,
                        }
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

        class Server(ThreadingHTTPServer):
            allow_reuse_address = True
            daemon_threads = True

        self._server = Server(("127.0.0.1", 0), Handler)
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


class AcpContextCleanupTest(unittest.TestCase):
    def _seed_unrelated_session(self, env: dict[str, str], root: Path, project: Path) -> str:
        res = subprocess.run(
            [
                BINARY, "antigravity", "acp", "turn", "start",
                "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low",
                "--text", "Unrelated baseline session.",
            ],
            env=env, cwd=root, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, check=True, timeout=30,
        )
        return json.loads(res.stdout)["result"]["session_id"]

    def _list_project_session_ids(self, env: dict[str, str], root: Path, project: Path) -> list[str]:
        res = subprocess.run(
            [BINARY, "antigravity", "acp", "session", "list", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, check=True, timeout=30,
        )
        return [item["id"] for item in json.loads(res.stdout)["result"]["sessions"]]

    def _run_context_case(self, env: dict[str, str], trace_path: Path) -> subprocess.CompletedProcess[str]:
        run_env = dict(
            env,
            PYTHONPATH=os.pathsep.join(
                str(p) for p in (ROOT / "cleanup" / "antigravity", ROOT / "cleanup")
            ),
        )
        return subprocess.run(
            [sys.executable, "-B", CONTEXT_SCRIPT, BINARY, trace_path],
            env=run_env, cwd=ROOT, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=120,
        )

    def _assert_only_unrelated_remains(self, env: dict[str, str], root: Path, other: Path, unrelated_id: str) -> None:
        conv_list = subprocess.run(
            ["agy", "conversations", "list", "--limit", "0"],
            env=env, cwd=root, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, check=True, timeout=30,
        )
        self.assertEqual(self._list_project_session_ids(env, root, other), [unrelated_id])
        self.assertEqual(UUID_RE.findall(conv_list.stdout), [unrelated_id], conv_list.stdout)

    def test_normal_path_cleans_owned_sessions_and_preserves_unrelated_session(self):
        with tempfile.TemporaryDirectory() as work, _ContextLoopbackServer() as srv:
            root = Path(work).resolve()
            home, tmp, other = root / "home", root / "tmp", root / "other"
            for d in (home, tmp, other):
                d.mkdir()
            env = isolated_env(home, tmp, base_url=srv.url)
            init_dummy_auth(env, home)
            unrelated_id = self._seed_unrelated_session(env, root, other)

            trace = root / "trace"
            trace.touch(mode=0o600)
            proc = self._run_context_case(env, trace)
            self.assertEqual(proc.returncode, 0, proc.stderr)

            load("antigravity")
            caps = report(BINARY, "antigravity")
            check_trace(
                trace.read_text().splitlines(),
                "antigravity",
                "acp",
                caps["interfaces"]["acp"],
                ("acp.turn.prompt.embedded-context", "acp.session.resume"),
            )
            self._assert_only_unrelated_remains(env, root, other, unrelated_id)

    def test_failure_path_still_cleans_owned_sessions_and_preserves_unrelated_session(self):
        with tempfile.TemporaryDirectory() as work, _ContextLoopbackServer(omit_secret_on_recall=True) as srv:
            root = Path(work).resolve()
            home, tmp, other = root / "home", root / "tmp", root / "other"
            for d in (home, tmp, other):
                d.mkdir()
            env = isolated_env(home, tmp, base_url=srv.url)
            init_dummy_auth(env, home)
            unrelated_id = self._seed_unrelated_session(env, root, other)

            trace = root / "trace"
            trace.touch(mode=0o600)
            proc = self._run_context_case(env, trace)
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("AssertionError", proc.stderr)
            self._assert_only_unrelated_remains(env, root, other, unrelated_id)

    def test_mid_turn_subprocess_error_cleans_pre_invocation_session(self):
        with tempfile.TemporaryDirectory() as work, _ContextLoopbackServer(fail_on_context_model_call=True) as srv:
            root = Path(work).resolve()
            home, tmp, other = root / "home", root / "tmp", root / "other"
            for d in (home, tmp, other):
                d.mkdir()
            env = isolated_env(home, tmp, base_url=srv.url)
            init_dummy_auth(env, home)
            unrelated_id = self._seed_unrelated_session(env, root, other)

            trace = root / "trace"
            trace.touch(mode=0o600)
            proc = self._run_context_case(env, trace)
            self.assertNotEqual(proc.returncode, 0)
            self._assert_only_unrelated_remains(env, root, other, unrelated_id)
