"""Check disposable ACP child lifetime, fail-closed targeting, and transcript isolation for child load/resume/prompt/fork."""
MEMBERS = ["acp.session.load", "acp.session.resume", "acp.turn.prompt", "acp.session.fork"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    init_dummy_auth,
    isolated_env,
    wait_child,
    wait_for_exit,
)


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class ChildLoopbackServer:
    def __init__(self, secret_path: Path):
        self.secret_path = secret_path
        self.hold_child_pre_planner = False
        self.hold_child = False
        self.hold_followup = False
        self.child_pre_planner_entered = threading.Event()
        self.child_pre_planner_release = threading.Event()
        self.child_entered = threading.Event()
        self.child_release = threading.Event()
        self.followup_entered = threading.Event()
        self.followup_release = threading.Event()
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
        if self.hold_followup:
            self.followup_entered.set()
            self.followup_release.wait(timeout=20)
            return [{"text": "FOLLOWUP_OK"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        has_fr = any(any("functionResponse" in p for p in c.get("parts", [])) for c in contents)

        if "PROBE_FOLLOWUP" in serialized or "PROBE_FORK_TURN" in serialized:
            return [{"text": "FOLLOWUP_OK"}]
        if "LIVE_CHILD_TASK" in serialized and "LIVE_PARENT_SPAWN" not in serialized:
            if not has_fr:
                if self.hold_child_pre_planner:
                    self.child_pre_planner_entered.set()
                    self.child_pre_planner_release.wait(timeout=60)
                return [
                    {"text": "LIVE_PARTIAL_STEP_1 "},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.secret_path)}}},
                ]
            if self.hold_child:
                self.child_entered.set()
                self.child_release.wait(timeout=60)
            return [{"text": "LIVE_CHILD_OK"}]
        if "LIVE_PARENT_SPAWN" in serialized:
            if not has_fr:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "research",
                            "Role": "Held Child",
                            "Prompt": "LIVE_CHILD_TASK",
                            "Workspace": "inherit",
                        },
                    }
                }]
            return [{"text": "LIVE_PARENT_OK"}]
        if "CHILD_TASK_M4" in serialized and "PARENT_SPAWN_M1" not in serialized:
            if not has_fr:
                return [{"functionCall": {"name": "read_file", "args": {"Path": str(self.secret_path)}}}]
            return [{"text": "CHILD_REPLY_M6"}]
        if "PARENT_SPAWN_M1" in serialized:
            if not has_fr:
                return [{
                    "functionCall": {
                        "name": "invoke_subagent",
                        "args": {
                            "TypeName": "research",
                            "Role": "Completed Child",
                            "Prompt": "CHILD_TASK_M4",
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

    def main_since(self, idx: int) -> list[dict]:
        with self._lock:
            return [body for path, body in self.requests[idx:] if "flash-lite" not in path]

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.child_pre_planner_release.set()
        self.child_release.set()
        self.followup_release.set()
        self._server.shutdown()
        self._server.server_close()


def run_checked(cli, args, env, root, tmp, project, other, before_project, before_other, srv, sig, *, hold_followup=False):
    pid = None
    srv.followup_entered.clear()
    srv.followup_release.clear()
    srv.hold_followup = hold_followup and sig is not None
    try:
        with subprocess.Popen(
            [*cli, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                pid = wait_child(proc, " acp")
                if sig is not None:
                    if hold_followup:
                        assert srv.followup_entered.wait(timeout=15), f"never reached held request for {args}"
                    proc.send_signal(sig)
                    srv.followup_release.set()
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == (-sig if sig else 0), (sig, proc.returncode, out, err)
                result = None if sig else json.loads(out)["result"]
            finally:
                srv.followup_release.set()
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        wait_for_exit(pid)
        pid = None
    finally:
        srv.hold_followup = False
        srv.followup_release.set()
        if pid is not None:
            try:
                import os
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    assert not list(tmp.glob("harnctl-*")), list(tmp.glob("harnctl-*"))
    assert not list(root.rglob("harnctl-*")), list(root.rglob("harnctl-*"))
    assert snapshot(project) == before_project
    assert snapshot(other) == before_other
    return result


binary = Path(sys.argv[1]).resolve()
trace_path = Path(sys.argv[2]).resolve()
cli = [binary, "antigravity", f"--trace={trace_path}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    secret_marker = f"CHILD_SECRET_{secrets.token_hex(6)}"
    secret_file = project / "child_secret.txt"
    secret_file.write_text(f"{secret_marker}\n", encoding="utf-8")

    with ChildLoopbackServer(secret_file) as srv:
        env = isolated_env(home, tmp, base_url=srv.url)
        init_dummy_auth(env, home)
        brain = home / ".gemini" / "antigravity-cli" / "brain"

        # Setup completed parent + child without trace credit.
        p_res = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "PARENT_SPAWN_M1"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=45,
        ))["result"]
        parent_id = p_res["session_id"]
        child_id = json.loads(subprocess.check_output(
            [*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", parent_id],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=15,
        ))["result"]["children"][0]["id"]

        before_project, before_other = snapshot(project), snapshot(other)
        parent_tx = brain / parent_id / ".system_generated/logs/transcript.jsonl"
        child_tx = brain / child_id / ".system_generated/logs/transcript.jsonl"
        parent_tx_before = parent_tx.read_text(encoding="utf-8")
        child_tx_before = child_tx.read_text(encoding="utf-8")

        # 1. Verify running/in-flight child supports snapshot load and fork (both before any PLANNER_RESPONSE
        #    and mid-turn with partial tool steps) while turn start fails closed, leaving source child,
        #    parent, workspace, and process table clean across signals and completion.
        srv.hold_child_pre_planner = True
        srv.hold_child = True
        live_proc = subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "LIVE_PARENT_SPAWN"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        try:
            assert srv.child_pre_planner_entered.wait(timeout=15), "held child never entered initial model request"
            deadline = time.monotonic() + 10
            live_parent_id = None
            live_child_id = None
            while time.monotonic() < deadline and live_child_id is None:
                for pdir in brain.iterdir():
                    if not pdir.is_dir() or pdir.name == parent_id:
                        continue
                    sub_dir = pdir / ".system_generated/subagents"
                    if sub_dir.exists():
                        files = list(sub_dir.glob("*.json"))
                        if files:
                            cid = files[0].stem
                            tx = brain / cid / ".system_generated/logs/transcript.jsonl"
                            if tx.is_file() and "LIVE_CHILD_TASK" in tx.read_text(encoding="utf-8"):
                                live_parent_id = pdir.name
                                live_child_id = cid
                                break
                time.sleep(0.05)
            assert live_parent_id and live_child_id, "running child descriptor/transcript not created"

            live_parent_tx = brain / live_parent_id / ".system_generated/logs/transcript.jsonl"
            live_child_tx = brain / live_child_id / ".system_generated/logs/transcript.jsonl"
            live_child_desc = brain / live_parent_id / ".system_generated/subagents" / f"{live_child_id}.json"
            live_target = ["--project", project, "--parent", live_parent_id, "--session", live_child_id]

            # 1a. Pre-PLANNER_RESPONSE snapshot load and fork preserve source and parent integrity.
            live_parent_tx_pre = live_parent_tx.read_text(encoding="utf-8")
            live_child_tx_pre = live_child_tx.read_text(encoding="utf-8")
            assert "PLANNER_RESPONSE" not in live_child_tx_pre
            pre_load = run_checked(cli, ["acp", "session", "load", *live_target], env, root, tmp, project, other, before_project, before_other, srv, None)
            assert pre_load["session_id"] == live_child_id and pre_load["parent_id"] == live_parent_id and pre_load["root_id"] == live_parent_id
            assert pre_load["updates"] == 0
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_pre
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_pre

            pre_fork = run_checked(cli, ["acp", "session", "fork", *live_target], env, root, tmp, project, other, before_project, before_other, srv, None)
            pre_fork_id = pre_fork["session_id"]
            assert pre_fork_id and pre_fork_id not in {parent_id, child_id, live_parent_id, live_child_id}
            assert pre_fork["parent_id"] == live_child_id
            idx = srv.snapshot_len()
            pre_fork_turn = run_checked(
                setup_cli, ["acp", "turn", "start", "--project", project, "--session", pre_fork_id, "--text", "PROBE_FORK_TURN"],
                env, root, tmp, project, other, before_project, before_other, srv, None,
            )
            assert pre_fork_turn["session_id"] == pre_fork_id and pre_fork_turn["stop_reason"] == "end_turn"
            pre_fork_reqs = srv.main_since(idx)
            assert len(pre_fork_reqs) == 1
            assert "LIVE_CHILD_TASK" in json.dumps(pre_fork_reqs[0]["contents"])
            assert "LIVE_PARENT_SPAWN" not in json.dumps(pre_fork_reqs[0]["contents"])
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_pre
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_pre

            # 1b. Advance running child to partial tool step and hold before final PLANNER_RESPONSE.
            srv.hold_child_pre_planner = False
            srv.child_pre_planner_release.set()
            assert srv.child_entered.wait(timeout=15), "held child never entered second model request"
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if "LIVE_PARTIAL_STEP_1" in live_child_tx.read_text(encoding="utf-8"):
                    break
                time.sleep(0.05)

            live_parent_tx_before = live_parent_tx.read_text(encoding="utf-8")
            live_child_tx_before = live_child_tx.read_text(encoding="utf-8")
            live_child_desc_before = live_child_desc.read_text(encoding="utf-8")
            assert "LIVE_CHILD_TASK" in live_child_tx_before
            assert "LIVE_PARTIAL_STEP_1" in live_child_tx_before
            assert "LIVE_CHILD_OK" not in live_child_tx_before

            req_before_live = srv.snapshot_len()
            brain_entries_before = {p.name for p in brain.iterdir()}

            for bad_live in (
                ["acp", "turn", "start", *live_target, "--text", "NO_INFLIGHT"],
                ["acp", "turn", "start", "--project", project, "--parent", live_parent_id, "--load-session", live_child_id, "--text", "NO_INFLIGHT_LOAD"],
                ["acp", "session", "load", "--project", project, "--session", live_child_id],
                ["acp", "session", "fork", "--project", project, "--session", live_child_id],
                ["acp", "session", "load", "--project", other, "--parent", live_parent_id, "--session", live_child_id],
                ["acp", "session", "fork", "--project", other, "--parent", live_parent_id, "--session", live_child_id],
            ):
                bad = subprocess.run(
                    [*cli, *bad_live], env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=15,
                )
                assert bad.returncode != 0 and not bad.stdout, bad_live
            assert srv.snapshot_len() == req_before_live
            assert {p.name for p in brain.iterdir()} == brain_entries_before
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_before
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_before
            assert live_child_desc.read_text(encoding="utf-8") == live_child_desc_before

            for sig in (signal.SIGTERM, signal.SIGKILL, None):
                res = run_checked(cli, ["acp", "session", "load", *live_target], env, root, tmp, project, other, before_project, before_other, srv, sig)
                if sig is None:
                    assert res["session_id"] == live_child_id
                    assert res["parent_id"] == live_parent_id
                    assert res["root_id"] == live_parent_id
                    assert res["updates"] >= 1
                    assert "LIVE_PARTIAL_STEP_1" in res["agent_text"]
                    assert "LIVE_CHILD_OK" not in res["agent_text"]
                    assert any(t["name"] == "read_file" and t["redacted"] is True for t in res["tools"]), res["tools"]
                    assert secret_marker not in json.dumps(res)
                    assert "LIVE_PARENT_SPAWN" not in json.dumps(res)
            assert srv.snapshot_len() == req_before_live
            assert {p.name for p in brain.iterdir()} == brain_entries_before
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_before
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_before
            assert live_child_desc.read_text(encoding="utf-8") == live_child_desc_before

            live_fork_id = None
            for sig in (signal.SIGTERM, signal.SIGKILL, None):
                res = run_checked(cli, ["acp", "session", "fork", *live_target], env, root, tmp, project, other, before_project, before_other, srv, sig)
                if sig is None:
                    live_fork_id = res["session_id"]
                    assert live_fork_id and live_fork_id not in {parent_id, child_id, live_parent_id, live_child_id, pre_fork_id}
                    assert res["parent_id"] == live_child_id
            assert live_fork_id is not None
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_before
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_before
            assert live_child_desc.read_text(encoding="utf-8") == live_child_desc_before

            idx = srv.snapshot_len()
            live_fork_turn = run_checked(
                setup_cli, ["acp", "turn", "start", "--project", project, "--session", live_fork_id, "--text", "PROBE_FORK_TURN"],
                env, root, tmp, project, other, before_project, before_other, srv, None,
            )
            assert live_fork_turn["session_id"] == live_fork_id and live_fork_turn["stop_reason"] == "end_turn"
            live_fork_reqs = srv.main_since(idx)
            assert len(live_fork_reqs) == 1
            live_fork_contents = json.dumps(live_fork_reqs[0]["contents"])
            assert "LIVE_CHILD_TASK" in live_fork_contents
            assert "LIVE_PARTIAL_STEP_1" in live_fork_contents
            assert secret_marker in live_fork_contents
            assert "LIVE_PARENT_SPAWN" not in live_fork_contents
            assert live_child_tx.read_text(encoding="utf-8") == live_child_tx_before
            assert live_parent_tx.read_text(encoding="utf-8") == live_parent_tx_before
            assert live_child_desc.read_text(encoding="utf-8") == live_child_desc_before
        finally:
            srv.hold_child_pre_planner = False
            srv.hold_child = False
            srv.child_pre_planner_release.set()
            srv.child_release.set()
            live_out, live_err = live_proc.communicate(timeout=30)
            assert live_proc.returncode == 0, live_err
        assert "LIVE_PARENT_OK" in json.loads(live_out)["result"]["text"]
        live_child_tx_after = live_child_tx.read_text(encoding="utf-8")
        assert "LIVE_CHILD_OK" in live_child_tx_after
        assert "PROBE_FORK_TURN" not in live_child_tx_after
        assert "PROBE_FORK_TURN" not in live_parent_tx.read_text(encoding="utf-8")
        assert not list(tmp.glob("harnctl-*")), list(tmp.glob("harnctl-*"))
        assert not list(root.rglob("harnctl-*")), list(root.rglob("harnctl-*"))
        assert snapshot(project) == before_project
        assert snapshot(other) == before_other

        # 2. Fail-closed targeting rejections (wrong project+parent, --brain override, different profile) leave state clean.
        stale_brain = root / "stale_brain"
        shutil.copytree(brain, stale_brain)
        other_home = root / "other_home"
        other_home.mkdir()
        other_env = isolated_env(other_home, tmp, base_url=srv.url)
        init_dummy_auth(other_env, other_home)
        (other_home / ".gemini" / "antigravity-cli" / "brain").mkdir(parents=True, exist_ok=True)

        req_before = srv.snapshot_len()
        for bad_args in (
            ["acp", "session", "load", "--project", project, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", brain, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id],
            ["acp", "turn", "start", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id, "--text", "NO"],
            ["acp", "session", "fork", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", other, "--parent", parent_id, "--session", child_id],
            ["acp", "turn", "start", "--project", other, "--parent", parent_id, "--session", child_id, "--text", "NO"],
            ["acp", "session", "fork", "--project", other, "--parent", parent_id, "--session", child_id],
        ):
            bad = subprocess.run([*cli, *bad_args], env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=20)
            assert bad.returncode != 0 and not bad.stdout, bad_args
        for bad_args in (
            ["acp", "session", "load", "--project", project, "--parent", parent_id, "--session", child_id],
            ["acp", "session", "load", "--project", project, "--brain", stale_brain, "--parent", parent_id, "--session", child_id],
        ):
            bad = subprocess.run([*cli, *bad_args], env=other_env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=20)
            assert bad.returncode != 0 and not bad.stdout, bad_args
        assert srv.snapshot_len() == req_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before
        assert child_tx.read_text(encoding="utf-8") == child_tx_before

        target = ["--project", project, "--parent", parent_id, "--session", child_id]

        # 3. acp.session.load on completed child (SIGTERM, SIGKILL, normal).
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            res = run_checked(cli, ["acp", "session", "load", *target], env, root, tmp, project, other, before_project, before_other, srv, sig)
            if sig is None:
                assert res["session_id"] == child_id and "CHILD_REPLY_M6" in res["agent_text"]
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        # 4. acp.session.fork on completed child (SIGTERM, SIGKILL, normal) + isolated follow-up.
        fork_id = None
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            res = run_checked(cli, ["acp", "session", "fork", *target], env, root, tmp, project, other, before_project, before_other, srv, sig)
            if sig is None:
                fork_id = res["session_id"]
                assert fork_id and fork_id != child_id and res["parent_id"] == child_id
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        idx = srv.snapshot_len()
        run_checked(setup_cli, ["acp", "turn", "start", "--project", project, "--session", fork_id, "--text", "PROBE_FORK_TURN"],
                    env, root, tmp, project, other, before_project, before_other, srv, None)
        fork_reqs = srv.main_since(idx)
        assert len(fork_reqs) == 1 and secret_marker in json.dumps(fork_reqs[0]["contents"])
        assert child_tx.read_text(encoding="utf-8") == child_tx_before
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before

        # 5. acp.session.resume + acp.turn.prompt on completed child (SIGTERM, SIGKILL on isolated children, normal on child_id).
        for sig in (signal.SIGTERM, signal.SIGKILL):
            sig_parent = json.loads(subprocess.check_output(
                [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "PARENT_SPAWN_M1"],
                env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=45,
            ))["result"]["session_id"]
            sig_child = json.loads(subprocess.check_output(
                [*setup_cli, "conversation", "subagent", "list", "--brain", brain, "--parent", sig_parent],
                env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=15,
            ))["result"]["children"][0]["id"]
            sig_target = ["--project", project, "--parent", sig_parent, "--session", sig_child]
            run_checked(
                cli, ["acp", "turn", "start", *sig_target, "--text", "PROBE_FOLLOWUP"],
                env, root, tmp, project, other, before_project, before_other, srv, sig, hold_followup=True,
            )

        idx = srv.snapshot_len()
        res = run_checked(
            cli, ["acp", "turn", "start", *target, "--text", "PROBE_FOLLOWUP"],
            env, root, tmp, project, other, before_project, before_other, srv, None, hold_followup=False,
        )
        assert res["session_id"] == child_id and res["stop_reason"] == "end_turn"
        reqs = srv.main_since(idx)
        assert len(reqs) == 1 and secret_marker in json.dumps(reqs[0]["contents"])
        assert parent_tx.read_text(encoding="utf-8") == parent_tx_before
        assert "PROBE_FOLLOWUP" in child_tx.read_text(encoding="utf-8")

        # 6. Verify trace receipts for all changed bindings.
        records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
        exercised = {r.get("binding") for r in records if r.get("outcome") in ("confirmed", "observed")}
        for r in records:
            exercised.update(r.get("controls", []))
        assert {"acp.session.load", "acp.session.resume", "acp.turn.prompt", "acp.session.fork"} <= exercised, records
