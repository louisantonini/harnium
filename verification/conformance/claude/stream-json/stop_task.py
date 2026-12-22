"""Verify stream-json stop_task targets only a running task on the owning connection."""

MEMBERS = ["stop_task"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl


class StopTaskMessages(BaseHTTPRequestHandler):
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
        try:
            self._emit(
                "message_start",
                message=dict(
                    id="msg_stop_task",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=8, output_tokens=0),
                ),
            )
            if "spawn-two-bg" in last_user and "toolu_bg1" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_bg1", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description="worker-1", prompt="hold-bg1", subagent_type="Explore", run_in_background=True,
                ))))
                self._emit("content_block_stop", index=0)
                self._emit("content_block_start", index=1, content_block=dict(type="tool_use", id="toolu_bg2", name="Agent", input={}))
                self._emit("content_block_delta", index=1, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description="worker-2", prompt="hold-bg2", subagent_type="general-purpose", run_in_background=True,
                ))))
                self._emit("content_block_stop", index=1)
                self._emit("message_delta", delta=dict(stop_reason="tool_use", stop_sequence=None), usage=dict(output_tokens=2))
                self._emit("message_stop")
                return
            if "spawn-sib-bg" in last_user and "toolu_sib" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_sib", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description="worker-sib", prompt="hold-sib", subagent_type="Explore", run_in_background=True,
                ))))
                self._emit("content_block_stop", index=0)
                self._emit("message_delta", delta=dict(stop_reason="tool_use", stop_sequence=None), usage=dict(output_tokens=2))
                self._emit("message_stop")
                return

            if "hold-bg1" in last_user and "tool_result" not in last_user:
                self.server.bg1_entered.set()
                self.server.bg1_release.wait(timeout=20)
                reply = "bg1-done"
            elif "hold-bg2" in last_user and "tool_result" not in last_user:
                self.server.bg2_entered.set()
                self.server.bg2_release.wait(timeout=20)
                reply = "bg2-done"
            elif "hold-sib" in last_user and "tool_result" not in last_user:
                self.server.sib_entered.set()
                self.server.sib_release.wait(timeout=20)
                reply = "sib-done"
            else:
                reply = "parent-ok"

            self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
            self._emit("content_block_stop", index=0)
            self._emit("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None), usage=dict(output_tokens=1))
            self._emit("message_stop")
        except (BrokenPipeError, ConnectionResetError):
            pass


def start_client(project: Path, env: dict):
    proc = subprocess.Popen(
        [
            "claude", "-p",
            "--input-format", "stream-json",
            "--output-format", "stream-json",
            "--verbose",
            "--tools", "Agent",
            "--allowedTools", "Agent",
        ],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    records = queue.Queue()
    threading.Thread(
        target=lambda: ([records.put(json.loads(line)) for line in proc.stdout if line.strip()], records.put(None)),
        daemon=True,
    ).start()
    return proc, records


def wait_for(records: queue.Queue, pred, timeout: float = 15.0):
    collected = []
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            item = records.get(timeout=max(0.05, deadline - time.monotonic()))
        except queue.Empty:
            break
        if item is None:
            break
        collected.append(item)
        if pred(item):
            return item, collected
    return None, collected


def pipe_stop_task(proc: subprocess.Popen, project: Path, env: dict, req_id: str, task_id: str) -> None:
    subprocess.run(
        [*harnctl, "stream-json", "stop-task", req_id, task_id],
        stdout=proc.stdin,
        env=env,
        cwd=project,
        check=True,
        timeout=10,
    )
    proc.stdin.flush()


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), StopTaskMessages) as server:
        server.bg1_entered = threading.Event()
        server.bg1_release = threading.Event()
        server.bg2_entered = threading.Event()
        server.bg2_release = threading.Event()
        server.sib_entered = threading.Event()
        server.sib_release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()

        home = Path(tmp).resolve()
        config = home / ".claude"
        config.mkdir(mode=0o700)
        project = home / "project"
        project.mkdir(mode=0o700)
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

        # Discovery & invalid input guard checks before touching any live stream
        caps = json.loads(
            subprocess.check_output([*harnctl, "bindings"], cwd=project, env=env, stdin=subprocess.DEVNULL, text=True, timeout=15)
        )["result"]
        assert caps["interfaces"]["stream-json"]["stop_task"]["implemented"] is True
        assert caps["interfaces"]["stream-json"]["stop_task"]["available"] is True
        for bad in ((), ("req",), ("   ", "a123"), ("req", "../escape"), ("req", "-flag"), ("req", "bad id")):
            res = subprocess.run(
                [*harnctl, "stream-json", "stop-task", *bad],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout)

        owner, owner_q = start_client(project, env)
        sibling, sib_q = start_client(project, env)
        try:
            owner.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "spawn-two-bg"}}) + "\n")
            owner.stdin.flush()
            res1, cols1 = wait_for(owner_q, lambda r: r.get("type") == "result")
            assert res1 and res1["subtype"] == "success", cols1
            started = [e for e in cols1 if e.get("type") == "system" and e.get("subtype") == "task_started"]
            assert len(started) == 2, started
            t1, t2 = started[0]["task_id"], started[1]["task_id"]
            sid = res1["session_id"]
            assert server.bg1_entered.wait(timeout=8) and server.bg2_entered.wait(timeout=8)

            sibling.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "spawn-sib-bg"}}) + "\n")
            sibling.stdin.flush()
            sib_res, sib_cols = wait_for(sib_q, lambda r: r.get("type") == "result")
            assert sib_res and sib_res["subtype"] == "success", sib_cols
            t_sib = next(e["task_id"] for e in sib_cols if e.get("type") == "system" and e.get("subtype") == "task_started")
            assert server.sib_entered.wait(timeout=8)

            # Wrong connection: piping stop-task for owner's t1 into sibling's stdin must not stop t1 or t_sib.
            pipe_stop_task(sibling, project, env, "wrong-conn", t1)
            wrong_resp, wrong_cols = wait_for(
                sib_q,
                lambda r: r.get("type") == "control_response" and r.get("response", {}).get("request_id") == "wrong-conn",
            )
            assert wrong_resp is not None
            assert not any(e.get("type") == "system" and e.get("subtype") == "task_notification" for e in wrong_cols)

            # Missing task on owner must not affect live tasks t1 or t2.
            pipe_stop_task(owner, project, env, "missing-task", "a0000000000000000")
            miss_resp, miss_cols = wait_for(
                owner_q,
                lambda r: r.get("type") == "control_response" and r.get("response", {}).get("request_id") == "missing-task",
            )
            assert miss_resp is not None
            assert not any(e.get("type") == "system" and e.get("subtype") == "task_notification" for e in miss_cols)

            # Targetable stop on owning connection stops only t1.
            pipe_stop_task(owner, project, env, "stop-t1", t1)
            stop_resp, stop_cols = wait_for(
                owner_q,
                lambda r: r.get("type") == "control_response" and r.get("response", {}).get("request_id") == "stop-t1",
            )
            assert stop_resp["response"]["subtype"] == "success", stop_resp
            assert any(
                e.get("type") == "system" and e.get("subtype") == "task_updated" and e.get("task_id") == t1
                for e in stop_cols
            ), stop_cols
            notif1 = next(
                (e for e in stop_cols if e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == t1),
                None,
            )
            if notif1 is None:
                notif1, _ = wait_for(
                    owner_q,
                    lambda r: r.get("type") == "system" and r.get("subtype") == "task_notification" and r.get("task_id") == t1,
                )
            assert notif1 is not None and notif1["status"] == "stopped", notif1
            assert not any(e.get("task_id") == t2 for e in stop_cols), stop_cols

            # Sibling task t2 on owner and sibling connection's t_sib both complete normally.
            server.bg2_release.set()
            notif2, _ = wait_for(
                owner_q,
                lambda r: r.get("type") == "system" and r.get("subtype") == "task_notification" and r.get("task_id") == t2,
            )
            assert notif2 is not None and notif2["status"] == "completed", notif2

            server.sib_release.set()
            notif_sib, _ = wait_for(
                sib_q,
                lambda r: r.get("type") == "system" and r.get("subtype") == "task_notification" and r.get("task_id") == t_sib,
            )
            assert notif_sib is not None and notif_sib["status"] == "completed", notif_sib

            # Parent owner connection remains alive and completes another turn.
            owner.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "parent-after-stop"}}) + "\n")
            owner.stdin.flush()
            res2, _ = wait_for(owner_q, lambda r: r.get("type") == "result")
            assert res2 is not None and res2["subtype"] == "success", res2

            sub_dir = next((config / "projects").glob(f"*/{sid}/subagents"))
            assert json.loads((sub_dir / f"agent-{t1}.meta.json").read_text()).get("stoppedByUser") is True
            assert json.loads((sub_dir / f"agent-{t2}.meta.json").read_text()).get("finished") is True
        finally:
            server.bg1_release.set()
            server.bg2_release.set()
            server.sib_release.set()
            for proc in (owner, sibling):
                try:
                    if proc.stdin and not proc.stdin.closed:
                        proc.stdin.close()
                    proc.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
            server.shutdown()
            server.server_close()
    print("stream-json stop_task targeted running task while preserving sibling tasks and parent.")


if __name__ == "__main__":
    main()
