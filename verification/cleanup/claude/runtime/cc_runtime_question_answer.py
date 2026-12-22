"""question.answer and question.answer-multi leave no pending dialog or residue on interruption, sibling, or fresh launch."""
MEMBERS = ["question.answer", "question.answer-multi"]

from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl

REVISION = os.environ["HARNCTL_TARGET_REVISION"]


class QuestionServer:
    """Loopback Anthropic Messages SSE server for bounded AskUserQuestion cleanup scenarios."""

    def __init__(self, scenarios: dict[str, tuple[str, dict]]):
        self.scenarios = scenarios
        self.lock = threading.Lock()
        self.emitted: set[str] = set()
        self.tool_results: dict[str, dict] = {}
        self.result_events: dict[str, threading.Event] = {
            tool_id: threading.Event() for tool_id, _ in scenarios.values()
        }
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def do_POST(self) -> None:
                path = self.path.split("?", 1)[0]
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                if path == "/v1/messages/count_tokens":
                    payload = json.dumps({"input_tokens": 8}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    return

                body = json.loads(raw)
                messages = body.get("messages", [])
                turn_msgs = []
                for msg in reversed(messages):
                    if msg.get("role") == "assistant":
                        break
                    turn_msgs.append(msg)

                user_texts = []
                seen_results = []
                for msg in turn_msgs:
                    content = msg.get("content", [])
                    if isinstance(content, list):
                        for block in content:
                            if not isinstance(block, dict):
                                continue
                            if block.get("type") == "tool_result":
                                seen_results.append(block)
                            elif block.get("type") == "text":
                                user_texts.append(block.get("text", ""))
                    elif isinstance(content, str):
                        user_texts.append(content)
                user_text = "\n".join(user_texts)

                with outer.lock:
                    for block in seen_results:
                        tid = block.get("tool_use_id")
                        if isinstance(tid, str):
                            outer.tool_results[tid] = block
                            ev = outer.result_events.get(tid)
                            if ev is not None:
                                ev.set()
                    chosen = None
                    for marker, spec in outer.scenarios.items():
                        tool_id = spec[0]
                        if marker in user_text and tool_id not in outer.emitted:
                            outer.emitted.add(tool_id)
                            chosen = spec
                            break

                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Connection", "close")
                self.end_headers()

                self._event(
                    "message_start",
                    message=dict(
                        id="msg_cu_question",
                        type="message",
                        role="assistant",
                        model=body.get("model", "claude-test"),
                        content=[],
                        usage=dict(input_tokens=8, output_tokens=0),
                    ),
                )
                if chosen is not None:
                    tool_id, payload = chosen
                    self._event(
                        "content_block_start",
                        index=0,
                        content_block=dict(type="tool_use", id=tool_id, name="AskUserQuestion", input={}),
                    )
                    self._event(
                        "content_block_delta",
                        index=0,
                        delta=dict(type="input_json_delta", partial_json=json.dumps(payload)),
                    )
                else:
                    self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                    self._event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
                self._event("content_block_stop", index=0)
                self._event(
                    "message_delta",
                    delta=dict(stop_reason="tool_use" if chosen is not None else "end_turn", stop_sequence=None),
                    usage=dict(output_tokens=2),
                )
                self._event("message_stop")

        self._srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._srv.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._srv.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *args):
        self._srv.shutdown()
        self._srv.server_close()
        self._thread.join(timeout=3)

    def wait_result(self, tool_id: str, timeout: float = 10.0) -> dict:
        ev = self.result_events[tool_id]
        assert ev.wait(timeout=timeout), f"missing tool_result for {tool_id}"
        with self.lock:
            return self.tool_results[tool_id]


@contextmanager
def launch_tui(home: Path, env: dict, sock: Path):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    stop_reader = threading.Event()
    proc = None
    reader = None
    try:
        proc = subprocess.Popen(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock), "--", "--permission-mode", "default"],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        def drain_loop() -> None:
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

        reader = threading.Thread(target=drain_loop, daemon=True)
        reader.start()

        def run_raw(*args, timeout: float = 10.0) -> subprocess.CompletedProcess:
            return subprocess.run(
                [*harnctl, *args],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=timeout,
                text=True,
            )

        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"claude exited early: {proc.returncode}"
            if sock.exists():
                res = run_raw("runtime", "inspect", "draft", "--socket", str(sock), timeout=5.0)
                if res.returncode == 0 and json.loads(res.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                    break
            time.sleep(0.05)
        else:
            raise TimeoutError("inspect socket did not become ready")

        instances = json.loads(run_raw("registry", "session", "discover").stdout)["result"]["sessions"]
        (instance,) = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        def invoke(*args, timeout: float = 10.0) -> dict:
            res = run_raw(*args, timeout=timeout)
            assert res.returncode == 0, (args, res.stderr, res.stdout)
            return json.loads(res.stdout)

        yield proc, master, target, invoke, run_raw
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


def wait_idle(invoke, target: list[str], timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        st = invoke("runtime", "inspect", "turn.status", *target)["result"]
        if st["query_active"] is False and st["loading"] is False:
            return
        time.sleep(0.05)
    raise AssertionError("turn did not return to idle")


def wait_pending(invoke, target: list[str], request_id: str, timeout: float = 10.0) -> dict:
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = invoke("runtime", "inspect", "question", *target)["result"]
        q = last.get("question")
        if last["pending"] and q and q["request_id"] == request_id and q["ready"] is True:
            return q
        time.sleep(0.05)
    raise AssertionError(f"pending question {request_id} did not become ready: last={last}")


def submit(invoke, target: list[str], text: str) -> None:
    wait_idle(invoke, target)
    res = invoke("runtime", "send", *target, "--text", text)["result"]
    assert res["accepted"] is True, (text, res)


def q_payload(question: str, header: str, options: list[tuple[str, str]], *, multi: bool) -> dict:
    return {
        "questions": [
            {
                "question": question,
                "header": header,
                "options": [{"label": lbl, "description": desc} for lbl, desc in options],
                "multiSelect": multi,
            }
        ]
    }


def run_check() -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        tmp_dir = root / "tmp"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)
        tmp_dir.mkdir(mode=0o700)

        (config / ".claude.json").write_text(
            json.dumps(
                dict(
                    hasCompletedOnboarding=True,
                    theme="dark",
                    lastOnboardingVersion=REVISION,
                    projects={str(home): dict(hasTrustDialogAccepted=True)},
                )
            )
        )

        scenarios = {
            "cu-q-single": (
                "toolu_cu_q_single",
                q_payload("Which storage backend should we use?", "Storage", [("SQLite", "Embedded"), ("Postgres", "Server")], multi=False),
            ),
            "cu-q-multi": (
                "toolu_cu_q_multi",
                q_payload(
                    "Which features should we enable?",
                    "Features",
                    [("Metrics", "Telemetry"), ("Tracing", "Traces"), ("Logging", "Logs")],
                    multi=True,
                ),
            ),
            "cu-q-s-int": (
                "toolu_cu_q_s_int",
                q_payload("Which cache should we use?", "Cache", [("Memory", "In-proc"), ("Disk", "On-disk")], multi=False),
            ),
            "cu-q-m-int": (
                "toolu_cu_q_m_int",
                q_payload("Which checks should run?", "Checks", [("Lint", "Static"), ("Tests", "Unit")], multi=True),
            ),
            "cu-q-sibling": (
                "toolu_cu_q_sib",
                q_payload("Which outputs do you want?", "Outputs", [("JSON", "Structured"), ("CSV", "Tabular")], multi=True),
            ),
            "cu-q-abrupt": (
                "toolu_cu_q_abrupt",
                q_payload("Which regions should deploy?", "Regions", [("US", "America"), ("EU", "Europe")], multi=True),
            ),
            "cu-q-fresh": (
                "toolu_cu_q_fresh",
                q_payload("Which mode?", "Mode", [("Fast", "Low latency"), ("Safe", "Extra checks")], multi=False),
            ),
        }

        with QuestionServer(scenarios) as srv:
            env = dict(
                PATH=os.environ["PATH"],
                HOME=str(home),
                XDG_CONFIG_HOME=str(home),
                XDG_CACHE_HOME=str(home),
                TMPDIR=str(tmp_dir),
                CLAUDE_CONFIG_DIR=str(config),
                ANTHROPIC_AUTH_TOKEN="local-test",
                ANTHROPIC_BASE_URL=srv.base_url,
                DISABLE_AUTOUPDATER="1",
                CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                TERM="xterm-256color",
            )

            s1 = root / "s1.sock"
            with launch_tui(home, env, s1) as (proc1, master1, target1, inv1, raw1):
                assert inv1("runtime", "inspect", "question", *target1)["result"] == {"pending": False, "question": None}

                # 1. Single-select answer: positive pending -> observed tool_result disposition + cleared state.
                submit(inv1, target1, "cu-q-single")
                q_s = wait_pending(inv1, target1, "toolu_cu_q_single")
                assert q_s["multi_select"] is False

                ans_s = inv1(
                    "runtime",
                    "question",
                    "answer",
                    *target1,
                    "--request-id",
                    "toolu_cu_q_single",
                    "--expect",
                    "Which storage backend should we use?",
                    "--choice",
                    "Postgres",
                )
                assert ans_s["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "question.answer",
                    "implementation": "inspector",
                    "outcome": "dispatched",
                }
                assert ans_s["result"] == {
                    "accepted": True,
                    "request_id": "toolu_cu_q_single",
                    "prompt": "Which storage backend should we use?",
                    "choice": "Postgres",
                }
                assert inv1("runtime", "inspect", "question", *target1)["result"] == {"pending": False, "question": None}
                tr_s = srv.wait_result("toolu_cu_q_single")
                assert "Postgres" in json.dumps(tr_s) and "SQLite" not in json.dumps(tr_s), tr_s
                wait_idle(inv1, target1)
                assert raw1(
                    "runtime", "question", "answer", *target1,
                    "--request-id", "toolu_cu_q_single", "--expect", "Which storage backend should we use?", "--choice", "Postgres",
                ).returncode != 0

                # 2. Multi-select answer: positive pending -> observed tool_result disposition + cleared state.
                submit(inv1, target1, "cu-q-multi")
                q_m = wait_pending(inv1, target1, "toolu_cu_q_multi")
                assert q_m["multi_select"] is True

                ans_m = inv1(
                    "runtime",
                    "question",
                    "answer-multi",
                    *target1,
                    "--request-id",
                    "toolu_cu_q_multi",
                    "--expect",
                    "Which features should we enable?",
                    "--choice",
                    "Metrics",
                    "--choice",
                    "Logging",
                )
                assert ans_m["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "question.answer-multi",
                    "implementation": "inspector",
                    "outcome": "dispatched",
                }
                assert ans_m["result"] == {
                    "accepted": True,
                    "request_id": "toolu_cu_q_multi",
                    "prompt": "Which features should we enable?",
                    "choices": ["Metrics", "Logging"],
                }
                assert inv1("runtime", "inspect", "question", *target1)["result"] == {"pending": False, "question": None}
                tr_m = srv.wait_result("toolu_cu_q_multi")
                assert "Metrics, Logging" in json.dumps(tr_m) and "Tracing" not in json.dumps(tr_m), tr_m
                wait_idle(inv1, target1)
                assert raw1(
                    "runtime", "question", "answer-multi", *target1,
                    "--request-id", "toolu_cu_q_multi", "--expect", "Which features should we enable?", "--choice", "Metrics",
                ).returncode != 0

                # 3. Interrupt pending single-select & multi-select questions and confirm clean recovery.
                submit(inv1, target1, "cu-q-s-int")
                wait_pending(inv1, target1, "toolu_cu_q_s_int")
                os.write(master1, b"\x1b")
                wait_idle(inv1, target1)
                assert inv1("runtime", "inspect", "question", *target1)["result"] == {"pending": False, "question": None}

                submit(inv1, target1, "cu-q-m-int")
                wait_pending(inv1, target1, "toolu_cu_q_m_int")
                os.write(master1, b"\x1b")
                wait_idle(inv1, target1)
                assert inv1("runtime", "inspect", "question", *target1)["result"] == {"pending": False, "question": None}

                submit(inv1, target1, "after-q-interrupt-plain")
                wait_idle(inv1, target1)
                assert proc1.poll() is None

                # 4. Concurrent sibling session in same project operates independently without leakage.
                s_sib = root / "sib.sock"
                with launch_tui(home, env, s_sib) as (proc_sib, _, target_sib, inv_sib, _):
                    assert inv_sib("runtime", "inspect", "question", *target_sib)["result"] == {
                        "pending": False,
                        "question": None,
                    }
                    submit(inv_sib, target_sib, "cu-q-sibling")
                    wait_pending(inv_sib, target_sib, "toolu_cu_q_sib")
                    assert inv1("runtime", "inspect", "question", *target1)["result"] == {
                        "pending": False,
                        "question": None,
                    }
                    inv_sib(
                        "runtime",
                        "question",
                        "answer-multi",
                        *target_sib,
                        "--request-id",
                        "toolu_cu_q_sib",
                        "--expect",
                        "Which outputs do you want?",
                        "--choice",
                        "CSV",
                    )
                    tr_sib = srv.wait_result("toolu_cu_q_sib")
                    assert "CSV" in json.dumps(tr_sib) and "JSON" not in json.dumps(tr_sib), tr_sib
                    wait_idle(inv_sib, target_sib)
                    assert proc_sib.poll() is None

                # 5. Leave a pending multi-select question open and terminate target abruptly (SIGTERM).
                submit(inv1, target1, "cu-q-abrupt")
                wait_pending(inv1, target1, "toolu_cu_q_abrupt")

            # Post-exit cleanup assertions
            assert not (config / "settings.json").exists()
            assert raw1("runtime", "inspect", "question", "--socket", str(s1)).returncode != 0
            assert raw1(
                "runtime", "question", "answer", "--socket", str(s1),
                "--request-id", "toolu_cu_q_abrupt", "--expect", "Which regions should deploy?", "--choice", "US",
            ).returncode != 0
            assert raw1(
                "runtime", "question", "answer-multi", "--socket", str(s1),
                "--request-id", "toolu_cu_q_abrupt", "--expect", "Which regions should deploy?", "--choice", "US",
            ).returncode != 0

            # 6. Fresh launch in same home/config starts clean and answers a fresh question normally.
            s2 = root / "s2.sock"
            with launch_tui(home, env, s2) as (proc2, _, target2, inv2, _):
                assert inv2("runtime", "inspect", "question", *target2)["result"] == {"pending": False, "question": None}
                st2 = inv2("runtime", "inspect", "turn.status", *target2)["result"]
                assert st2["query_active"] is False and st2["loading"] is False, st2
                submit(inv2, target2, "cu-q-fresh")
                wait_pending(inv2, target2, "toolu_cu_q_fresh")
                inv2(
                    "runtime",
                    "question",
                    "answer",
                    *target2,
                    "--request-id",
                    "toolu_cu_q_fresh",
                    "--expect",
                    "Which mode?",
                    "--choice",
                    "Fast",
                )
                tr_f = srv.wait_result("toolu_cu_q_fresh")
                assert "Fast" in json.dumps(tr_f) and "Safe" not in json.dumps(tr_f), tr_f
                wait_idle(inv2, target2)
                assert not (config / "settings.json").exists()
                assert proc2.poll() is None


run_check()
