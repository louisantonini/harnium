"""Disposable Claude macOS PTY integration test for interactive tool permission approval."""

MEMBERS = ['approval', 'approval.resolve']

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import Messages, harnctl, requests


class ApprovalServer(Messages):
    def do_POST(self):
        path = self.path.split("?", 1)[0]
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        if path == "/v1/messages/count_tokens":
            payload = json.dumps({"input_tokens": 8}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        if path != "/v1/messages":
            self.send_response(404)
            self.end_headers()
            return
        body = json.loads(raw)
        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
            self.wfile.flush()

        # Inspect all trailing user messages since the last assistant message,
        # and skip any tool_use_id already answered.
        messages = body.get("messages", [])
        turn_msgs = []
        for msg in reversed(messages):
            if msg.get("role") == "assistant":
                break
            turn_msgs.append(msg)
        latest_text = json.dumps(turn_msgs)
        resolved_ids = {
            b.get("tool_use_id")
            for m in messages
            if isinstance(m.get("content"), list)
            for b in m["content"]
            if isinstance(b, dict) and b.get("type") == "tool_result"
        }

        tool = None
        for key, spec in self.server.scenarios.items():
            if key in latest_text and spec[0] not in resolved_ids:
                tool = spec
                break

        event(
            "message_start",
            message=dict(
                id="msg_approval",
                type="message",
                role="assistant",
                model=body["model"],
                content=[],
                usage=dict(input_tokens=8, output_tokens=0),
            ),
        )
        if tool:
            tool_id, name, payload = tool
            event(
                "content_block_start",
                index=0,
                content_block=dict(type="tool_use", id=tool_id, name=name, input={}),
            )
            event(
                "content_block_delta",
                index=0,
                delta=dict(type="input_json_delta", partial_json=json.dumps(payload)),
            )
        else:
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
        event("content_block_stop", index=0)
        event(
            "message_delta",
            delta=dict(stop_reason="tool_use" if tool else "end_turn", stop_sequence=None),
            usage=dict(output_tokens=1),
        )
        event("message_stop")


def run_test(home: Path, server: ThreadingHTTPServer) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "approval.sock"

    denied_file = home / "denied.txt"
    allowed_file_1 = home / "allowed1.txt"
    allowed_file_2 = home / "allowed2.txt"
    bash_file = home / "bash-ok.txt"

    server.scenarios = {
        "probe-question": (
            "toolu_q_01",
            "AskUserQuestion",
            {
                "questions": [
                    {
                        "question": "Pick a disposable label?",
                        "header": "Label",
                        "options": [
                            {"label": "Alpha", "description": "First choice"},
                            {"label": "Beta", "description": "Second choice"},
                        ],
                        "multiSelect": False,
                    }
                ]
            },
        ),
        "probe-write-deny": (
            "toolu_write_deny",
            "Write",
            {"file_path": str(denied_file), "content": "deny-body"},
        ),
        "probe-write-allow-1": (
            "toolu_write_allow_1",
            "Write",
            {"file_path": str(allowed_file_1), "content": "allow-body-1"},
        ),
        "probe-write-allow-2": (
            "toolu_write_allow_2",
            "Write",
            {"file_path": str(allowed_file_2), "content": "allow-body-2"},
        ),
        "probe-bash-allow": (
            "toolu_bash_allow",
            "Bash",
            {"command": f"touch {bash_file}"},
        ),
    }

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        TERM="xterm-256color",
    )

    def invoke(*args, timeout: float = 10.0) -> subprocess.CompletedProcess:
        return subprocess.run(
            [*harnctl, *args],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    for op in ("approval", "approval.resolve"):
        assert caps["interfaces"]["runtime"][op]["implemented"] is True, op
        assert caps["interfaces"]["runtime"][op]["available"] is None, op

    resolve_inputs = {
        item["name"]: item for item in caps["interfaces"]["runtime"]["approval.resolve"]["contract"]["inputs"]
    }
    assert resolve_inputs["decision"]["choices"] == ["allow", "deny"], resolve_inputs

    # Pre-launch negative cases
    assert invoke("runtime", "inspect", "approval", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "approval", "resolve", "--socket", str(sock), "--id", "toolu_x", "--decision", "deny").returncode != 0
    assert invoke("runtime", "approval", "resolve", "--socket", str(sock), "--id", "toolu_x", "--decision", "allow-session").returncode != 0

    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                theme="dark",
                lastOnboardingVersion=caps["installed_version"],
                projects={str(home): dict(hasTrustDialogAccepted=True)},
            )
        )
    )

    master, slave = pty.openpty()
    output = bytearray()
    output_lock = threading.Lock()
    stop_reader = threading.Event()
    proc = None
    reader = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [
                *harnctl,
                "cli",
                "launch",
                "--inspect-socket",
                str(sock),
                "--",
                "--permission-mode",
                "default",
            ],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        def pty_reader() -> None:
            while not stop_reader.is_set():
                if not select.select([master], [], [], 0.05)[0]:
                    continue
                try:
                    chunk = os.read(master, 8192)
                except OSError as exc:
                    if exc.errno in (errno.EIO, errno.EBADF):
                        break
                    raise
                if not chunk:
                    break
                with output_lock:
                    output.extend(chunk)
                    if len(output) > 262144:
                        del output[:-131072]

        reader = threading.Thread(target=pty_reader, daemon=True)
        reader.start()

        def drain(duration: float = 0.05) -> None:
            time.sleep(duration)

        # Wait for composer ready
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, output[-250:]
            reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                break
        else:
            raise AssertionError("Claude composer did not become ready")

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["interfaces"]["runtime"]["approval"]["available"] is True
        assert connected["interfaces"]["runtime"]["approval.resolve"]["available"] is True

        # Wrong instance identity fails closed
        assert invoke("runtime", "inspect", "approval", "--socket", str(sock), "--instance", "unknown").returncode != 0
        assert (
            invoke(
                "runtime", "approval", "resolve", "--socket", str(sock), "--instance", "unknown",
                "--id", "toolu_x", "--decision", "deny",
            ).returncode
            != 0
        )

        def inspect_approval():
            r = invoke("runtime", "inspect", "approval", *target)
            assert r.returncode == 0, (r.stderr, r.stdout)
            rec = json.loads(r.stdout)
            assert rec["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "approval",
                "implementation": "inspector",
                "outcome": "observed",
            }
            return rec["result"]["pending"]

        def wait_idle(timeout: float = 10.0) -> None:
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain(0.05)
                r = invoke("runtime", "inspect", "turn.status", *target)
                if r.returncode == 0:
                    st = json.loads(r.stdout)["result"]
                    if st["query_active"] is False and st["loading"] is False:
                        return
            raise AssertionError("turn did not return to idle")

        def wait_pending(expected_id: str, timeout: float = 10.0) -> dict:
            deadline = time.monotonic() + timeout
            last = None
            while time.monotonic() < deadline:
                drain(0.05)
                last = inspect_approval()
                if last is not None and last["id"] == expected_id and last["ready"] is True:
                    return last
            raise AssertionError(f"pending prompt {expected_id} did not become ready; last={last}")

        def submit(text: str) -> None:
            wait_idle()
            r = invoke("runtime", "send", *target, "--text", text)
            assert r.returncode == 0 and json.loads(r.stdout)["result"]["accepted"], (text, r.stderr, r.stdout)

        # Idle state: no pending prompt
        assert inspect_approval() is None
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_none", "--decision", "deny").returncode != 0

        # 1. Clarification question (AskUserQuestion) must be excluded (prove mounted via inspect question)
        before_q = len(requests)
        submit("probe-question")
        deadline = time.monotonic() + 10
        mounted_q = None
        last_q = None
        while time.monotonic() < deadline:
            drain(0.05)
            q_res = invoke("runtime", "inspect", "question", *target)
            last_q = (q_res.returncode, q_res.stdout, q_res.stderr)
            if q_res.returncode == 0:
                q_body = json.loads(q_res.stdout)["result"]
                if q_body["pending"] and q_body["question"]["request_id"] == "toolu_q_01":
                    mounted_q = q_body["question"]
                    break
        assert mounted_q is not None, f"AskUserQuestion dialog did not mount: reqs={len(requests)-before_q} last_q={last_q}"
        assert inspect_approval() is None
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_q_01", "--decision", "allow").returncode != 0
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_q_01", "--decision", "deny").returncode != 0
        os.write(master, b"\x1b")
        wait_idle()

        # 2. Write permission prompt: inspect exposes all options + permissionResult, reject wrong ID & persistent decision, then deny explicitly
        submit("probe-write-deny")
        pending = wait_pending("toolu_write_deny")
        assert pending["tool"] == "Write", pending
        assert pending["input"] == {"file_path": str(denied_file), "content": "deny-body"}, pending
        assert pending["decisions"] == ["allow", "deny"], pending
        assert [o["single_shot_decision"] for o in pending["options"] if o["single_shot_decision"]] == ["allow", "deny"], pending
        assert any(o["option_type"] == "accept-session" and o["label_omitted"] is True for o in pending["options"]), pending
        assert pending["permission_result"]["behavior"] == "ask", pending
        assert pending["payload_extra"]["operationType"] == "write", pending
        assert pending["selector"]["decline_value"] == "no", pending
        assert pending["ready"] is True
        assert not denied_file.exists()

        # Mismatched ID fails closed and leaves prompt intact
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_wrong", "--decision", "allow").returncode != 0
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_write_deny", "--decision", "allow-session").returncode != 0
        assert inspect_approval()["id"] == "toolu_write_deny"
        assert not denied_file.exists()

        # Explicit deny succeeds and clears prompt without creating the file
        deny_proc = invoke("runtime", "approval", "resolve", *target, "--id", "toolu_write_deny", "--decision", "deny")
        assert deny_proc.returncode == 0, (deny_proc.stderr, deny_proc.stdout)
        deny_rec = json.loads(deny_proc.stdout)
        assert deny_rec["meta"] == {
            "harness": "claude",
            "namespace": "runtime", "binding": "approval.resolve",
            "implementation": "inspector",
            "outcome": "dispatched",
        }
        assert deny_rec["result"] == {
            "id": "toolu_write_deny",
            "tool": "Write",
            "decision": "deny",
            "resolved": True,
        }
        assert inspect_approval() is None
        # Stale ID replay fails closed
        assert invoke("runtime", "approval", "resolve", *target, "--id", "toolu_write_deny", "--decision", "deny").returncode != 0
        wait_idle()
        assert not denied_file.exists()

        # 3. Write permission prompt: explicit allow once, then confirm no persistent grant on second Write
        submit("probe-write-allow-1")
        pending = wait_pending("toolu_write_allow_1")
        assert pending["tool"] == "Write"
        assert not allowed_file_1.exists()

        allow_proc = invoke("runtime", "approval", "resolve", *target, "--id", "toolu_write_allow_1", "--decision", "allow")
        assert allow_proc.returncode == 0, (allow_proc.stderr, allow_proc.stdout)
        allow_rec = json.loads(allow_proc.stdout)
        assert allow_rec["result"] == {
            "id": "toolu_write_allow_1",
            "tool": "Write",
            "decision": "allow",
            "resolved": True,
        }
        wait_idle()
        assert allowed_file_1.read_text() == "allow-body-1"

        # Second Write must STILL ask for permission (proving no persistent grant was made)
        submit("probe-write-allow-2")
        pending2 = wait_pending("toolu_write_allow_2")
        assert pending2["tool"] == "Write"
        assert not allowed_file_2.exists()
        assert (
            invoke("runtime", "approval", "resolve", *target, "--id", "toolu_write_allow_2", "--decision", "deny").returncode
            == 0
        )
        wait_idle()
        assert not allowed_file_2.exists()

        # 4. Bash permission prompt lacks explicit single-shot option metadata -> inspect still exposes full options & permissionResult, while resolve fails closed without running command
        before_bash = len(requests)
        submit("probe-bash-allow")
        bash_pending = wait_pending("toolu_bash_allow")
        assert bash_pending["tool"] == "Bash", bash_pending
        assert bash_pending["decisions"] == [], bash_pending
        assert [o["value"] for o in bash_pending["options"]] == [
            "yes",
            "yes-apply-suggestions",
            "yes-enable-auto-mode",
            "no",
        ], bash_pending["options"]
        assert bash_pending["options"][1]["label"] is None and bash_pending["options"][1]["label_omitted"] is True
        assert bash_pending["permission_result"]["behavior"] == "ask", bash_pending
        assert isinstance(bash_pending["permission_result"].get("suggestions"), list), bash_pending
        assert bash_pending["payload_extra"]["command"] == f"touch {bash_file}", bash_pending
        assert (
            invoke("runtime", "approval", "resolve", *target, "--id", "toolu_bash_allow", "--decision", "allow").returncode
            != 0
        )
        assert (
            invoke("runtime", "approval", "resolve", *target, "--id", "toolu_bash_allow", "--decision", "deny").returncode
            != 0
        )
        os.write(master, b"\x1b")
        wait_idle()
        assert not bash_file.exists()

        print("Interactive tool permission inspection and single-shot allow/deny verified.")
    finally:
        stop_reader.set()
        if slave != -1:
            os.close(slave)
        if proc is not None and proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        if reader is not None:
            reader.join(timeout=2)
        os.close(master)

    # Post-exit negative cases
    assert invoke("runtime", "inspect", "approval", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "approval", "resolve", "--socket", str(sock), "--id", "toolu_x", "--decision", "deny").returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ApprovalServer
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server)
    finally:
        server.shutdown()
