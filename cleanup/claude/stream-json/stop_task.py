"""stream-json stop_task stays local and leaves no residue across EOF, signals, invalid calls, and siblings."""

MEMBERS = ["stop_task"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from filesystem_fixture import snapshot

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL = [str(BINARY), "claude", *([f"--trace={TRACE}"] if TRACE else [])]


class CleanupMessages(BaseHTTPRequestHandler):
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
                    id="msg_cu_stop",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=8, output_tokens=0),
                ),
            )
            if "spawn-bg" in last_user and "toolu_bg" not in all_msgs:
                self._emit("content_block_start", index=0, content_block=dict(type="tool_use", id="toolu_bg", name="Agent", input={}))
                self._emit("content_block_delta", index=0, delta=dict(type="input_json_delta", partial_json=json.dumps(dict(
                    description="bg-worker", prompt="hold-bg", subagent_type="Explore", run_in_background=True,
                ))))
                self._emit("content_block_stop", index=0)
                self._emit("message_delta", delta=dict(stop_reason="tool_use", stop_sequence=None), usage=dict(output_tokens=1))
                self._emit("message_stop")
                return
            if "hold-bg" in last_user and "tool_result" not in last_user:
                self.server.bg_entered.set()
                self.server.bg_release.wait(timeout=20)
                reply = "bg-done"
            else:
                reply = "ok"
            self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
            self._emit("content_block_stop", index=0)
            self._emit("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None), usage=dict(output_tokens=1))
            self._emit("message_stop")
        except (BrokenPipeError, ConnectionResetError):
            pass


def start_stream(project: Path, env: dict):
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
        start_new_session=True,
    )
    q = queue.Queue()
    threading.Thread(
        target=lambda: ([q.put(json.loads(line)) for line in proc.stdout if line.strip()], q.put(None)),
        daemon=True,
    ).start()
    return proc, q


def wait_for(q: queue.Queue, pred, timeout: float = 15.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            item = q.get(timeout=max(0.05, deadline - time.monotonic()))
        except queue.Empty:
            break
        if item is None:
            break
        if pred(item):
            return item
    return None


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), CleanupMessages) as server:
        server.bg_entered = threading.Event()
        server.bg_release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()

        root = Path(tmp).resolve()
        home = root / "home"
        config = root / ".claude"
        project = root / "project"
        for d in (home, config, project):
            d.mkdir(mode=0o700)
        (project / "marker.txt").write_text("keep\n")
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

        # Invalid invocations leave zero residue.
        before_neg = snapshot(root)
        for bad in ((), ("req",), ("   ", "a123"), ("req", "../escape")):
            res = subprocess.run(
                [*HARNCTL, "stream-json", "stop-task", *bad],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert res.returncode != 0 and not res.stdout
        assert snapshot(root) == before_neg

        sibling, sib_q = start_stream(project, env)
        try:
            sibling.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "sib-baseline"}}) + "\n")
            sibling.stdin.flush()
            assert wait_for(sib_q, lambda r: r.get("type") == "result")["subtype"] == "success"

            for sig in (None, signal.SIGKILL):
                server.bg_entered.clear()
                server.bg_release.clear()
                target, target_q = start_stream(project, env)
                try:
                    target.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "spawn-bg"}}) + "\n")
                    target.stdin.flush()
                    started = wait_for(target_q, lambda r: r.get("type") == "system" and r.get("subtype") == "task_started")
                    assert started is not None
                    task_id = started["task_id"]
                    assert wait_for(target_q, lambda r: r.get("type") == "result")["subtype"] == "success"
                    assert server.bg_entered.wait(timeout=8)

                    subprocess.run(
                        [*HARNCTL, "stream-json", "stop-task", "req-clean", task_id],
                        stdout=target.stdin,
                        cwd=project,
                        env=env,
                        check=True,
                        timeout=10,
                    )
                    target.stdin.flush()
                    resp = wait_for(
                        target_q,
                        lambda r: r.get("type") == "control_response" and r.get("response", {}).get("request_id") == "req-clean",
                    )
                    assert resp is not None and resp["response"]["subtype"] == "success"
                    if sig is None:
                        target.stdin.close()
                        assert target.wait(timeout=8) == 0
                    else:
                        target.send_signal(sig)
                        assert target.wait(timeout=8) == -sig
                finally:
                    server.bg_release.set()
                    if target.poll() is None:
                        os.killpg(target.pid, signal.SIGKILL)
                        target.wait(timeout=5)

                # Project marker and sibling client remain intact.
                assert (project / "marker.txt").read_text() == "keep\n"
                assert sorted(p.name for p in project.iterdir()) == ["marker.txt"]
                assert sibling.poll() is None
                sibling.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": "sib-after"}}) + "\n")
                sibling.stdin.flush()
                assert wait_for(sib_q, lambda r: r.get("type") == "result")["subtype"] == "success"
        finally:
            server.bg_release.set()
            if sibling.poll() is None:
                sibling.stdin.close()
                try:
                    sibling.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    os.killpg(sibling.pid, signal.SIGKILL)
                    sibling.wait(timeout=5)
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    main()
