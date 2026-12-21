"""Derived binding verification for `antigravity conversation resolve` against real pinned AGY on local loopback."""

MEMBERS = ["session.resolve"]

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


class ResolveLoopbackServer:
    def __init__(self, child_file: Path, gc_file: Path, live_file: Path):
        self.child_file = child_file
        self.gc_file = gc_file
        self.live_file = live_file
        self.hold_live_child = False
        self.live_child_entered = threading.Event()
        self.live_child_release = threading.Event()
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
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)

        if "LIVE_CHILD_TASK" in serialized and "LIVE_PARENT_SPAWN" not in serialized:
            if fr_count == 0:
                return [
                    {"text": "LIVE_PARTIAL_1 "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.live_file)}}},
                ]
            if self.hold_live_child:
                self.live_child_entered.set()
                self.live_child_release.wait(timeout=30)
            return [{"text": "LIVE_CHILD_FINAL"}]

        if "LIVE_PARENT_SPAWN" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Live Child",
                            "Prompt": "LIVE_CHILD_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "LIVE_PARENT_FINAL"}]

        if "OTHER_CHILD_TASK" in serialized and "OTHER_PARENT_SPAWN" not in serialized:
            return [{"text": "OTHER_CHILD_OK"}]

        if "OTHER_PARENT_SPAWN" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "research",
                            "Role": "Other Child",
                            "Prompt": "OTHER_CHILD_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "OTHER_PARENT_OK"}]

        if "GC_TASK" in serialized and "CHILD_TASK" not in serialized:
            if fr_count == 0:
                return [{"functionCall": {"name": "read_file", "args": {"Path": str(self.gc_file)}}}]
            return [{"text": "GC_OK"}]

        if "CHILD_TASK" in serialized and "PARENT_SPAWN" not in serialized:
            if fr_count == 0:
                return [
                    {"text": "CHILD_STEP_1 "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.child_file)}}},
                ]
            if fr_count == 1:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Nested Grandchild",
                            "Prompt": "GC_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "CHILD_OK"}]

        if "PARENT_SPAWN" in serialized:
            if fr_count == 0:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "self",
                            "Role": "Direct Child",
                            "Prompt": "CHILD_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "PARENT_OK"}]

        return [{"text": "OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def snapshot_len(self) -> int:
        with self._lock:
            return len(self.requests)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.live_child_release.set()
        self._server.shutdown()
        self._server.server_close()


def isolated_env(home: Path, tmp: Path, base_url: str) -> dict[str, str]:
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp),
        "BROWSER": "/usr/bin/false",
        "GEMINI_API_KEY": "dummy-test-key",
        "GOOGLE_GEMINI_BASE_URL": base_url,
        "GEMINI_API_BASE_URL": base_url,
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
    }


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


def run_cli(cmd: list, env: dict[str, str], cwd: Path) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, env=env, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45)


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, other_home, tmp, project, other = (
        root / "home",
        root / "other_home",
        root / "tmp",
        root / "project",
        root / "other",
    )
    for d in (home, other_home, tmp, project, other):
        d.mkdir()
    child_file = project / "child.txt"
    gc_file = project / "gc.txt"
    live_file = project / "live.txt"
    child_file.write_text("CHILD_BODY\n", encoding="utf-8")
    gc_file.write_text("GC_BODY\n", encoding="utf-8")
    live_file.write_text("LIVE_BODY\n", encoding="utf-8")

    with ResolveLoopbackServer(child_file, gc_file, live_file) as srv:
        env = isolated_env(home, tmp, srv.url)
        other_env = isolated_env(other_home, tmp, srv.url)
        init_dummy_auth(env, home)
        init_dummy_auth(other_env, other_home)
        brain = home / ".gemini" / "antigravity-cli" / "brain"

        p_res = run_cli([*setup_cli, "acp", "turn", "start", "--project", project, "--text", "PARENT_SPAWN"], env, root)
        assert p_res.returncode == 0, p_res.stderr
        parent_id = json.loads(p_res.stdout)["result"]["session_id"]

        o_res = run_cli([*setup_cli, "acp", "turn", "start", "--project", other, "--text", "OTHER_PARENT_SPAWN"], env, root)
        assert o_res.returncode == 0, o_res.stderr
        other_parent_id = json.loads(o_res.stdout)["result"]["session_id"]

        children = json.loads(
            run_cli([*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id], env, root).stdout
        )["result"]["children"]
        assert len(children) == 1
        child_id = children[0]["id"]

        grandchildren = json.loads(
            run_cli([*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", child_id], env, root).stdout
        )["result"]["children"]
        assert len(grandchildren) == 1
        gc_id = grandchildren[0]["id"]

        other_children = json.loads(
            run_cli([*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", other_parent_id], env, root).stdout
        )["result"]["children"]
        assert len(other_children) == 1
        other_child_id = other_children[0]["id"]

        tx_paths = {
            sid: brain / sid / ".system_generated" / "logs" / "transcript.jsonl"
            for sid in (parent_id, child_id, gc_id, other_parent_id, other_child_id)
        }
        tx_before = {sid: path.read_text(encoding="utf-8") for sid, path in tx_paths.items()}

        def resolve_ok(proj: Path, sid: str, *, use_env=env) -> dict:
            before_reqs = srv.snapshot_len()
            res = run_cli([*cli, "conversation", "resolve", "--project", proj, "--session", sid], use_env, root)
            assert res.returncode == 0, (sid, res.stderr)
            assert srv.snapshot_len() == before_reqs, f"resolve triggered model request for {sid}"
            payload = json.loads(res.stdout)
            assert payload["meta"]["binding"] == "session.resolve"
            assert payload["meta"]["outcome"] == "observed"
            result = payload["result"]
            assert set(result.keys()) == {"session_id", "parent_id", "root_id", "project"}, result
            return result

        def resolve_fail(proj: Path, sid: str, *, use_env=env) -> None:
            before_reqs = srv.snapshot_len()
            res = run_cli([*cli, "conversation", "resolve", "--project", proj, "--session", sid], use_env, root)
            assert res.returncode != 0, f"expected fail for {sid} in {proj}: {res.stdout}"
            assert res.stdout == "", f"unexpected stdout on failure: {res.stdout}"
            assert srv.snapshot_len() == before_reqs, f"failed resolve triggered model request for {sid}"

        # Positive: root, direct child, grandchild.
        assert resolve_ok(project, parent_id) == {
            "session_id": parent_id,
            "parent_id": None,
            "root_id": parent_id,
            "project": str(project),
        }
        resolved_child = resolve_ok(project, child_id)
        assert resolved_child == {
            "session_id": child_id,
            "parent_id": parent_id,
            "root_id": parent_id,
            "project": str(project),
        }
        assert resolve_ok(project, gc_id) == {
            "session_id": gc_id,
            "parent_id": child_id,
            "root_id": parent_id,
            "project": str(project),
        }

        # Existing --parent requirement on acp session load is preserved and composes with resolve output.
        no_parent = run_cli([*setup_cli, "acp", "session", "load", "--project", project, "--session", child_id], env, root)
        assert no_parent.returncode != 0 and no_parent.stdout == ""
        with_parent = run_cli(
            [*setup_cli, "acp", "session", "load", "--project", project, "--parent", resolved_child["parent_id"], "--session", child_id],
            env,
            root,
        )
        assert with_parent.returncode == 0, with_parent.stderr
        assert json.loads(with_parent.stdout)["result"]["root_id"] == resolved_child["root_id"]

        # Positive: verified running mid-turn child resolves without completion or liveness inference.
        srv.hold_live_child = True
        live_proc = subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "LIVE_PARENT_SPAWN"],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            assert srv.live_child_entered.wait(timeout=20), "held child never entered model request"
            known = {parent_id, child_id, gc_id, other_parent_id, other_child_id}
            live_parent_id = None
            live_child_id = None
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and live_child_id is None:
                for pdir in brain.iterdir():
                    if not pdir.is_dir() or pdir.name in known:
                        continue
                    sub_dir = pdir / ".system_generated" / "subagents"
                    if sub_dir.is_dir():
                        files = list(sub_dir.glob("*.json"))
                        if files:
                            live_parent_id = pdir.name
                            live_child_id = files[0].stem
                            break
                time.sleep(0.05)
            assert live_parent_id and live_child_id
            live_tx = brain / live_child_id / ".system_generated" / "logs" / "transcript.jsonl"
            live_tx_before = live_tx.read_text(encoding="utf-8")
            assert resolve_ok(project, live_child_id) == {
                "session_id": live_child_id,
                "parent_id": live_parent_id,
                "root_id": live_parent_id,
                "project": str(project),
            }
            assert live_tx.read_text(encoding="utf-8") == live_tx_before
        finally:
            srv.live_child_release.set()
            live_proc.communicate(timeout=30)
            assert live_proc.returncode == 0

        # Negative cases: missing, wrong project, wrong HOME profile, duplicate ancestors, cycles, symlinks.
        resolve_fail(project, "99999999-9999-4999-8999-999999999999")
        resolve_fail(other, parent_id)
        resolve_fail(other, child_id)
        resolve_fail(other, gc_id)
        resolve_fail(project, other_child_id)
        resolve_fail(project, parent_id, use_env=other_env)
        resolve_fail(project, child_id, use_env=other_env)
        resolve_fail(project, gc_id, use_env=other_env)

        # Duplicate parent / ancestor claim fails closed on child and grandchild.
        dup_desc = brain / other_parent_id / ".system_generated" / "subagents" / f"{child_id}.json"
        shutil.copyfile(brain / parent_id / ".system_generated" / "subagents" / f"{child_id}.json", dup_desc)
        try:
            resolve_fail(project, child_id)
            resolve_fail(project, gc_id)
        finally:
            dup_desc.unlink()

        # Cycle in descriptors fails closed.
        cyc_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        cyc_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
        for src, dst in ((cyc_a, cyc_b), (cyc_b, cyc_a)):
            d = brain / src / ".system_generated" / "subagents"
            d.mkdir(parents=True, exist_ok=True)
            (d / f"{dst}.json").write_text(
                json.dumps({"conversationId": dst, "state": "SUBAGENT_STATE_ALIVE", "workspaceUris": [project.as_uri()]}),
                encoding="utf-8",
            )
        resolve_fail(project, cyc_a)

        # Symlinked --project, HOME, and brain/<child> fail closed.
        proj_link = root / "proj_link"
        proj_link.symlink_to(project)
        resolve_fail(proj_link, child_id)

        home_link = root / "home_link"
        home_link.symlink_to(home)
        resolve_fail(project, parent_id, use_env=isolated_env(home_link, tmp, srv.url))

        gc_dir = brain / gc_id
        gc_backup = root / "gc_backup"
        shutil.move(gc_dir, gc_backup)
        gc_dir.symlink_to(gc_backup)
        try:
            resolve_fail(project, gc_id)
        finally:
            gc_dir.unlink()
            shutil.move(gc_backup, gc_dir)

        for sid, before_text in tx_before.items():
            assert tx_paths[sid].read_text(encoding="utf-8") == before_text
